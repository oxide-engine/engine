//! La sessione di editing: il processo di gioco, il collegamento BRP e lo
//! stato condiviso fra i pannelli (entità, selezione, componenti della
//! selezione, log, annulla/ripeti).
//!
//! È un'entità GPUI globale; i pannelli la osservano e si ridisegnano quando
//! cambia. Ogni chiamata BRP gira sul background executor: il thread
//! dell'interfaccia non aspetta mai la rete.

use crate::i18n::{tr, trf};
use crate::brp::{self, BrpClient, EntityComponents, EntityRow};
use crate::game_process::{GameProcess, OutputLine};
use crate::project::ProjectState;
use crate::log::{Level, LogBuffer};
use crate::reflect::Schema;
use crate::toasts::Toast;
use crate::undo::{Command, Edit, Group, UndoLog};
use crate::viewport::ViewportSync;
use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString};
use oxide_protocol::editing::{EntityKind, SerializedEntities, Snap, SpawnEntities, Stats, ViewMode, ViewQuality};
use oxide_protocol::terrain;
use oxide_protocol::{EditorPoll, GizmoMode, PROTOCOL_VERSION, TransformData};
use std::collections::HashMap;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

mod folders;
pub mod level;
pub mod show;
pub use level::Code;

#[derive(Debug, Clone, PartialEq)]
pub enum GameState {
    NotStarted,
    /// Compilazione del gioco del progetto: l'ultima riga di cargo.
    Building(String),
    /// Compilato, aspetta che finisca il primo import degli asset.
    WaitingForAssets,
    Starting,
    Connected,
    /// Il progetto usa un'altra versione dell'engine (il suo protocollo; 0 se non si sa).
    Incompatible(u32),
    /// Il processo è terminato da solo.
    Exited(String),
    Failed(String),
}

impl GameState {
    pub fn label(&self) -> SharedString {
        match self {
            Self::NotStarted => tr("Game: not started"),
            Self::Building(step) if step.is_empty() => tr("Building game…"),
            Self::Building(step) => trf("Building game: {step}", &[("step", step)]).into(),
            Self::WaitingForAssets => tr("Waiting for the asset import…"),
            Self::Starting => tr("Starting game…"),
            Self::Connected => tr("Game: running"),
            Self::Incompatible(version) => {
                trf("Incompatible protocol: editor {editor}, game {game}", &[("editor", &PROTOCOL_VERSION), ("game", version)]).into()
            }
            Self::Exited(reason) => trf("Game exited: {reason}", &[("reason", reason)]).into(),
            Self::Failed(reason) => trf("Error: {reason}", &[("reason", reason)]).into(),
        }
    }

    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    /// Stato da evidenziare (gioco caduto o non raggiungibile).
    pub fn is_problem(&self) -> bool {
        matches!(self, Self::Incompatible(_) | Self::Exited(_) | Self::Failed(_))
    }
}

/// Il colore dello stato nella barra in basso.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ready,
    Playing,
    Busy,
    Problem,
}

/// A che punto è il caricamento del gioco: lo mostra la splash di avvio.
/// Ricomincia da `Game` a ogni (ri)avvio del gioco.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loading {
    /// Con un progetto: cargo compila il gioco.
    Building,
    /// Compilato: si aspetta la fine del primo import degli asset.
    Assets,
    /// Processo avviato, si aspetta che risponda al BRP.
    Game,
    /// Il gioco risponde: si legge lo schema di reflection.
    Reflection,
    /// Collegato: si leggono le entità della scena.
    Scene,
    /// La scena è nell'editor.
    Done,
}

/// I componenti dell'entità selezionata, come li ha letti l'ultima richiesta.
pub struct Details {
    pub entity: u64,
    pub components: EntityComponents,
}

/// Un messaggio dal thread che compila il gioco.
enum BuildMessage {
    Progress(String),
    Percent(u8),
    Diagnostic(Level, String),
    /// La configurazione usata davvero (Debug se il progetto non ha il
    /// profilo `development`).
    Config(oxide_project::BuildConfiguration),
    /// `None`: non è cambiato niente rispetto a ciò che gira.
    Done(Result<Option<Built>, BuildError>),
}

/// Un eseguibile appena compilato.
struct Built {
    /// La copia da lanciare: quello di cargo resta libero per la prossima build.
    executable: PathBuf,
    /// Quando cargo lo ha scritto.
    time: std::time::SystemTime,
}

struct BuildError {
    errors: usize,
    text: String,
}

pub struct Session {
    /// Eseguibile indicato a mano (`--game`): niente build.
    pub game_override: Option<PathBuf>,
    /// La compilazione in corso.
    build: Option<Receiver<BuildMessage>>,
    level: level::Level,
    /// Compilato, da lanciare appena finisce il primo import.
    pending_launch: Option<PathBuf>,
    /// A new build is replacing the running game: the scene is being copied
    /// and the old process still answers. Cleared when the process goes.
    switching: bool,
    main_hwnd: isize,
    pub state: GameState,
    pub loading: Loading,
    game: Option<GameProcess>,
    client: Option<Arc<BrpClient>>,
    /// Cresce a ogni avvio: i task di un processo precedente si fermano da soli.
    generation: u64,
    output: Option<Receiver<OutputLine>>,
    pub log: LogBuffer,
    pub entities: Vec<EntityRow>,
    /// The toast that asks to wait while the game compiles.
    compile_toast: Option<crate::toasts::ToastId>,
    /// The progress the compile toast shows now.
    compile_toast_percent: Option<Option<u8>>,
    /// Le cartelle dell'Outliner create o lasciate vuote in questa sessione
    /// (quelle con entità vengono dal gioco): vedi `crate::folders`.
    pub empty_folders: std::collections::BTreeSet<String>,
    /// L'entità principale della selezione (gizmo, Details).
    pub selected: Option<u64>,
    /// Tutta la selezione, principale compresa (ultima).
    pub selection: Vec<u64>,
    /// Play-In-Editor in corso.
    pub playing: bool,
    /// Show mode asked while Play was starting: it begins with Play.
    show_pending: bool,
    /// Show mode is on in the game.
    show_on: bool,
    /// The show started with "Launch Show Without Editor".
    launched_show: Option<show::LaunchedShow>,
    /// L'ultimo stato annunciato con la scritta nel viewport.
    hinted: (bool, bool, bool),
    /// In Play, staccati dalla camera del gioco.
    pub ejected: bool,
    /// In Play, con il mouse liberato.
    pub mouse_released: bool,
    pub snap: Snap,
    pub view_mode: ViewMode,
    /// Velocità della camera del viewport, in metri al secondo.
    pub camera_speed: f32,
    /// Il salvataggio della velocità, quando smette di cambiare.
    camera_speed_save: Option<gpui::Task<()>>,
    /// I visualizer che il gioco collegato sa disegnare (menu "Visualize").
    pub view_modes: Vec<oxide_protocol::visualization::VisualizationInfo>,
    pub stats: Option<Stats>,
    /// Entità copiate con Ctrl+C.
    pub clipboard: Option<SerializedEntities>,
    pub details: Option<Details>,
    pub schema: Arc<Schema>,
    pub undo: UndoLog,
    pub paused: bool,
    pub gizmo_mode: GizmoMode,
    pub viewport: ViewportSync,
    pub scene_path: Option<PathBuf>,
    /// La configurazione con cui è stato compilato il gioco che gira.
    pub build_config: Option<oxide_project::BuildConfiguration>,
    /// Il gioco che gira è compilato con Tracy.
    pub build_tracy: bool,
    /// L'overlay delle statistiche nel viewport (`stat unit` / `stat gpu`).
    pub stats_overlay: oxide_protocol::profiler::OverlayMode,
    /// Gli elementi del menu Show accesi: restano tali quando il gioco riparte.
    show: Vec<ShowItem>,
    /// Console variables da passare al gioco a ogni avvio (`--set`): quelle
    /// della riga di comando dell'editor più quelle impostate dalla control
    /// API senza salvarle. Così restano dopo `game.restart`.
    pub cvar_overrides: std::collections::BTreeMap<String, String>,
    /// `undo.changes()` all'ultimo salvataggio o caricamento della scena.
    saved_changes: u64,
    /// Revisioni lette dall'ultimo poll del runtime.
    runtime_selection_revision: u64,
    play_revision: Option<u64>,
    last_stats: Instant,
    world_revision: Option<u64>,
    poll_in_flight: bool,
    details_in_flight: bool,
    last_details: Instant,
    /// Errori BRP consecutivi: oltre una soglia si ritenta il collegamento.
    failures: u32,
}

/// Una voce del menu Show del viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowItem {
    Grid,
    Gizmos,
    Colliders,
    Navmesh,
    Skeletons,
}

impl ShowItem {
    pub const ALL: [ShowItem; 5] = [Self::Grid, Self::Gizmos, Self::Colliders, Self::Navmesh, Self::Skeletons];

    pub fn key(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Gizmos => "gizmos",
            Self::Colliders => "colliders",
            Self::Navmesh => "navmesh",
            Self::Skeletons => "skeletons",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Grid => "Grid",
            Self::Gizmos => "Transform Gizmo",
            Self::Colliders => "Colliders",
            Self::Navmesh => "Navmesh",
            Self::Skeletons => "Skeletons",
        }
    }
}

struct GlobalSession(Entity<Session>);

impl Global for GlobalSession {}

const TICK: Duration = Duration::from_millis(100);
const DETAILS_REFRESH: Duration = Duration::from_millis(400);
const STATS_REFRESH: Duration = Duration::from_millis(1000);

/// Il protocollo dell'engine usato dal gioco, se non è quello di questo editor.
fn other_engine(game_dir: &std::path::Path) -> Option<u32> {
    let engine = oxide_devloop::engine::engine_of(game_dir)?;
    // Una copia che non c'è più vale come un'altra versione.
    let version = oxide_devloop::engine::protocol_of(&engine).unwrap_or(0);
    (version != PROTOCOL_VERSION).then_some(version)
}

/// Un livello pesante che si sta caricando può rispondere tardi: si riprova,
/// finché il gioco c'è.
fn patiently<T>(request: impl Fn() -> anyhow::Result<T>) -> anyhow::Result<T> {
    let mut result = request();
    for _ in 0..8 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
        result = request();
    }
    result
}

impl Session {
    pub fn init(cx: &mut App) -> Entity<Session> {
        let session = cx.new(|cx| {
            let mut session = Self {
                game_override: None,
                cvar_overrides: crate::cli::get().cvars.iter().cloned().collect(),
                build: None,
                level: Default::default(),
                pending_launch: None,
                switching: false,
                main_hwnd: 0,
                state: GameState::NotStarted,
                loading: Loading::Game,
                game: None,
                client: None,
                generation: 0,
                output: None,
                log: LogBuffer::default(),
                entities: Vec::new(),
                compile_toast: None,
                compile_toast_percent: None,
                empty_folders: Default::default(),
                selected: None,
                selection: Vec::new(),
                playing: false,
                show_pending: false,
                show_on: false,
                launched_show: None,
                hinted: Default::default(),
                ejected: false,
                mouse_released: false,
                snap: Snap::default(),
                view_mode: ViewMode::default(),
                camera_speed: crate::settings::Settings::global(cx).camera_speed,
                camera_speed_save: None,
                view_modes: Vec::new(),
                stats: None,
                clipboard: None,
                details: None,
                schema: Arc::new(Schema::default()),
                undo: UndoLog::default(),
                paused: true,
                gizmo_mode: GizmoMode::Translate,
                viewport: ViewportSync::new(),
                build_config: None,
                build_tracy: false,
                stats_overlay: Default::default(),
                show: vec![ShowItem::Grid, ShowItem::Gizmos],
                scene_path: None,
                saved_changes: 0,
                runtime_selection_revision: 0,
                play_revision: None,
                last_stats: Instant::now(),
                world_revision: None,
                poll_in_flight: false,
                details_in_flight: false,
                last_details: Instant::now(),
                failures: 0,
            };
            session.start_ticking(cx);
            session
        });
        cx.set_global(GlobalSession(session.clone()));
        session
    }

    pub fn global(cx: &App) -> Entity<Session> {
        cx.global::<GlobalSession>().0.clone()
    }

    fn start_ticking(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Avvia il gioco agganciandolo alla finestra principale dell'editor.
    pub fn start(&mut self, main_hwnd: isize, cx: &mut Context<Self>) {
        self.main_hwnd = main_hwnd;
        self.open_level(cx);
    }

    /// Il livello di un progetto appena aperto: niente di prima vale più.
    pub fn open_level(&mut self, cx: &mut Context<Self>) {
        self.drop_process();
        self.entities.clear();
        self.empty_folders.clear();
        self.selected = None;
        self.selection.clear();
        self.undo.clear();
        self.mark_saved();
        self.build = None;
        self.pending_launch = None;
        self.reset_level(cx);
        self.compile(cx);
    }

    /// "Update Project": il progetto passa all'engine di questo editor.
    pub fn update_project(&mut self, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(matches!(self.state, GameState::Incompatible(_)), "the project already uses this version of OxideEngine");
        let engine = oxide_devloop::template::engine_root_from_build().context("the OxideEngine folder is unknown")?;
        ProjectState::global(cx).update(cx, |state, cx| state.update_engine(&engine, cx))?;
        self.log.editor(Level::Info, tr("The project now uses this version of OxideEngine").to_string());
        self.open_level(cx);
        Ok(())
    }

    /// Compila il progetto. Il livello aperto resta com'è e passa al codice
    /// nuovo solo se la compilazione riesce. Con `--game` rilancia l'eseguibile.
    pub fn compile(&mut self, cx: &mut Context<Self>) {
        if let Some(executable) = self.game_override.clone() {
            // Un eseguibile dato da fuori (--game): la configurazione non si sa.
            self.build_config = None;
            self.build_tracy = false;
            if self.game.is_some() {
                self.reload_level(cx);
            } else {
                self.launch(executable, cx);
            }
            return;
        }
        let game_dir = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.game_dir.clone());
        let config = Self::wanted_build_config(cx).0;
        let tracy = crate::settings::Settings::global(cx).game_tracy;
        match game_dir {
            Some(Ok(dir)) => match other_engine(&dir) {
                // Compilarlo prenderebbe minuti per finire comunque qui.
                Some(version) => {
                    self.state = GameState::Incompatible(version);
                    self.log.editor(Level::Error, self.state.label().to_string());
                }
                None => self.start_build(dir, config, tracy, cx),
            },
            Some(Err(err)) => {
                self.state = GameState::Failed(err.clone());
                self.log.editor(Level::Error, err);
            }
            None => self.state = GameState::NotStarted,
        }
        cx.notify();
    }

    /// Chiude il processo del livello. Ciò che si vedeva (entità, selezione,
    /// annulla) resta: chi lo rilancia lo rimette.
    fn drop_process(&mut self) {
        if self.playing {
            self.undo.unpark(&HashMap::new());
            self.selection = std::mem::take(&mut self.level.selection);
            self.selected = None;
        }
        // Il vecchio processo (se c'è) muore qui: `Drop` lo termina.
        self.game = None;
        self.switching = false;
        self.client = None;
        self.viewport.set_client(None);
        self.generation += 1;
        self.details = None;
        self.playing = false;
        self.ejected = false;
        self.mouse_released = false;
        self.hinted = Default::default();
        self.paused = true;
        self.play_revision = None;
        self.undo.unlock();
        self.world_revision = None;
        self.runtime_selection_revision = 0;
        self.poll_in_flight = false;
        self.details_in_flight = false;
        self.failures = 0;
        self.stats_overlay = Default::default();
    }

    /// Compila il crate del gioco in un thread di lavoro; le righe di cargo e
    /// la diagnostica arrivano all'Output Log.
    /// La configurazione da usare e da dove viene: `[game] profile` del
    /// progetto, altrimenti la preferenza dell'editor.
    pub fn wanted_build_config(cx: &App) -> (oxide_project::BuildConfiguration, &'static str) {
        let project = ProjectState::global(cx).read(cx).current.as_ref().and_then(|open| open.project.config.game.profile);
        match project {
            Some(config) => (config, "project"),
            None => (crate::settings::Settings::global(cx).game_build, "preferences"),
        }
    }

    fn start_build(&mut self, dir: PathBuf, config: oxide_project::BuildConfiguration, tracy: bool, cx: &mut Context<Self>) {
        let (sender, receiver) = mpsc::channel();
        self.build = Some(receiver);
        self.build_config = Some(config);
        self.build_tracy = tracy;
        self.compile_started();
        if self.game.is_none() {
            self.state = GameState::Building(String::new());
            self.loading = Loading::Building;
        }
        let running = self.running_build();
        self.log.editor(
            Level::Info,
            trf("Building the game ({config}) in {path}…", &[("config", &config.label()), ("path", &dir.display())]),
        );
        if tracy {
            self.log.editor(Level::Info, tr("Tracy is enabled: connect the Tracy profiler to the game (see docs/profiler.md)"));
        }
        let spawned = std::thread::Builder::new().name("oxide-game-build".into()).spawn(move || {
            let result = build_game(&dir, config, tracy, running, &sender);
            let _ = sender.send(BuildMessage::Done(result));
        });
        if let Err(err) = spawned {
            self.state = GameState::Failed(err.to_string());
        }
        cx.notify();
    }

    fn launch(&mut self, executable: PathBuf, cx: &mut Context<Self>) {
        self.drop_process();
        self.show_on = false;
        self.show_pending = false;
        self.hide_level();
        self.set_executable(&executable);
        let project = ProjectState::global(cx).read(cx).root().map(PathBuf::from);
        self.loading = Loading::Game;
        let (sender, receiver) = mpsc::channel();
        let cvars: Vec<(String, String)> = self.cvar_overrides.iter().map(|(name, value)| (name.clone(), value.clone())).collect();
        match GameProcess::spawn(&executable, project.as_deref(), &cvars, self.main_hwnd, sender) {
            Ok(game) => {
                self.log.editor(Level::Info, trf("Starting {path} (BRP port {port})", &[("path", &executable.display()), ("port", &game.brp_port)]));
                let client = Arc::new(BrpClient::new(game.brp_port));
                // Il viewport può già dire al gioco dove mettersi: il thread
                // ritenta finché il gioco non risponde.
                self.viewport.set_client(Some(client.clone()));
                self.client = Some(client);
                self.output = Some(receiver);
                self.game = Some(game);
                self.state = GameState::Starting;
                self.connect(cx);
            }
            Err(err) => {
                self.state = GameState::Failed(format!("{err:#}"));
                self.log.editor(Level::Error, format!("{err:#}"));
            }
        }
        cx.notify();
    }

    /// Aspetta che il gioco risponda, controlla la versione del protocollo,
    /// poi legge schema ed entità.
    fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let generation = self.generation;
        self.state = GameState::Starting;
        cx.spawn(async move |this, cx| {
            let hello = loop {
                let attempt = {
                    let client = client.clone();
                    cx.background_executor().spawn(async move { client.hello() }).await
                };
                let alive = this
                    .update(cx, |this, _| this.generation == generation && this.game.is_some())
                    .unwrap_or(false);
                if !alive {
                    return;
                }
                match attempt {
                    Ok(hello) => break hello,
                    Err(_) => cx.background_executor().timer(Duration::from_millis(250)).await,
                }
            };
            let compatible = hello.protocol_version == PROTOCOL_VERSION;
            if compatible {
                this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.loading = Loading::Reflection;
                        cx.notify();
                    }
                })
                .ok();
            }
            let schema = if compatible {
                let client = client.clone();
                Some(cx.background_executor().spawn(async move { patiently(|| client.registry_schema()) }).await)
            } else {
                None
            };
            let view_modes = if compatible {
                let client = client.clone();
                cx.background_executor().spawn(async move { patiently(|| client.view_modes()) }).await.unwrap_or_default()
            } else {
                Vec::new()
            };
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if !compatible && this.build.is_some() {
                    // Un eseguibile di una versione precedente: si aspetta quello nuovo.
                    this.drop_process();
                    this.state = GameState::Building(String::new());
                    this.loading = Loading::Building;
                    cx.notify();
                    return;
                }
                if !compatible {
                    this.state = GameState::Incompatible(hello.protocol_version);
                    this.log.editor(Level::Error, this.state.label().to_string());
                    cx.notify();
                    return;
                }
                match schema {
                    Some(Ok(schema)) => this.schema = Arc::new(Schema::from_registry(schema)),
                    Some(Err(err)) => this.log.editor(Level::Warn, format!("{}: {err:#}", tr("Reflection schema not available"))),
                    None => {}
                }
                this.view_modes = view_modes;
                // Il gioco riparte in Lit: rimettiamo il modo scelto, se c'è ancora.
                let mode = match this.view_mode {
                    ViewMode::Visualize(id) if !this.view_modes.iter().any(|info| info.id == id) => ViewMode::Lit,
                    mode => mode,
                };
                if mode != ViewMode::Lit {
                    this.set_view_mode(mode, cx);
                } else {
                    this.view_mode = mode;
                }
                this.send_camera_speed(cx);
                this.send_view_quality(cx);
                this.state = GameState::Connected;
                for item in [ShowItem::Grid, ShowItem::Colliders, ShowItem::Navmesh] {
                    // Griglia, gizmo e scheletri viaggiano insieme; gli altri partono spenti.
                    let changed = match item {
                        ShowItem::Grid => !this.shows(item) || !this.shows(ShowItem::Gizmos) || this.shows(ShowItem::Skeletons),
                        _ => this.shows(item),
                    };
                    if changed {
                        this.send_show(item, cx);
                    }
                }
                this.loading = Loading::Scene;
                this.failures = 0;
                this.log.editor(Level::Info, tr("Connected to the game").to_string());
                // Il runtime parte con la simulazione in pausa.
                this.paused = true;
                this.restore_level(cx);
                this.refresh_entities(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.drain_build(cx) | self.keep_level(cx);
        self.sync_compile_toast(cx);
        if !self.playing
            && ProjectState::global(cx).read(cx).current.as_ref().is_none_or(|open| open.imported)
            && let Some(executable) = self.pending_launch.take().or_else(|| self.previous_executable())
        {
            self.switch_to(executable, cx);
            changed = true;
        }
        if let Some(output) = &self.output {
            while let Ok(line) = output.try_recv() {
                self.log.push_game_line(line.stream, &line.text);
                changed = true;
            }
        }
        if let Some(game) = &mut self.game
            && let Some(status) = game.exit_status()
        {
            let reason = match status.code() {
                Some(0) => tr("exited normally").to_string(),
                Some(code) => trf("exit code {code}", &[("code", &format!("{code:#x}"))]),
                None => tr("terminated").to_string(),
            };
            self.level_exited(reason, status.success(), cx);
            changed = true;
        }
        if self.state.is_connected() {
            self.poll(cx);
            if self.last_details.elapsed() >= DETAILS_REFRESH {
                self.refresh_details(cx);
            }
            if self.last_stats.elapsed() >= STATS_REFRESH {
                self.refresh_stats(cx);
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Chiede al runtime cosa è successo nel viewport (selezione, gizmo).
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.poll_in_flight {
            return;
        }
        let Some(client) = self.client.clone() else { return };
        self.poll_in_flight = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.poll() }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.poll_in_flight = false;
                match result {
                    Ok(poll) => {
                        this.failures = 0;
                        this.apply_poll(poll, cx);
                    }
                    Err(err) => this.note_failure(err, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn note_failure(&mut self, err: anyhow::Error, cx: &mut Context<Self>) {
        self.failures += 1;
        // Qualche errore isolato è normale (il gioco è occupato); tanti di
        // fila vogliono dire che il collegamento è perso: si ritenta.
        if self.failures == 10 && self.game.is_some() {
            self.log.editor(Level::Warn, trf("Connection lost ({error}), reconnecting…", &[("error", &format!("{err:#}"))]));
            self.connect(cx);
            cx.notify();
        }
    }

    fn apply_poll(&mut self, poll: EditorPoll, cx: &mut Context<Self>) {
        let mut changed = self.show_level(poll.ready);
        self.level.camera = poll.camera.clone();
        if let Some(speed) = poll.camera_speed {
            self.remember_camera_speed(speed, cx);
        }
        let keystrokes = poll.keystrokes.clone();
        self.run_viewport_keystrokes(keystrokes, poll.playing && !poll.ejected, cx);
        // Play o Stop: le entità di prima non esistono più.
        if self.play_revision != Some(poll.play_revision) {
            let first = self.play_revision.is_none();
            self.play_revision = Some(poll.play_revision);
            if !first {
                // Allo Stop ci pensa `stop`, che sa gli id ricreati.
                if poll.playing {
                    self.level_parked();
                    self.forget_world(cx);
                }
                changed = true;
            }
        }
        if poll.selection_revision != self.runtime_selection_revision {
            self.runtime_selection_revision = poll.selection_revision;
            let selection = if poll.selection.is_empty() { poll.selected.into_iter().collect() } else { poll.selection };
            if self.selection != selection {
                self.selection = selection;
                let primary = self.selection.last().copied();
                if self.selected != primary {
                    self.selected = primary;
                    self.details = None;
                    self.refresh_details(cx);
                }
                changed = true;
            }
        }
        let edits: Vec<Command> = poll
            .transform_edits
            .into_iter()
            .map(|edit| {
                Command::Write(Edit {
                    label: tr("Gizmo transform").to_string(),
                    entity: edit.entity,
                    component: brp::TRANSFORM.into(),
                    path: String::new(),
                    before: transform_json(&edit.before),
                    after: transform_json(&edit.after),
                })
            })
            .collect();
        // Un trascinamento su più entità si annulla in un passo solo.
        match edits.len() {
            0 => {}
            1 => self.undo.record(edits.into_iter().next().expect("uno")),
            _ => self.undo.record(Command::Batch {
                label: tr("Gizmo transform").to_string(),
                commands: edits,
            }),
        }
        for edit in poll.terrain_edits {
            self.undo.record(Command::Terrain(edit));
            changed = true;
        }
        if self.world_revision != Some(poll.world_revision) {
            self.world_revision = Some(poll.world_revision);
            self.refresh_entities(cx);
        }
        if self.gizmo_mode != poll.gizmo_mode
            || self.paused != poll.paused
            || self.playing != poll.playing
            || self.ejected != poll.ejected
            || self.mouse_released != poll.mouse_released
            || self.snap != poll.snap
            || self.view_mode != poll.view_mode
        {
            self.gizmo_mode = poll.gizmo_mode;
            self.paused = poll.paused;
            self.playing = poll.playing;
            self.ejected = poll.ejected;
            self.mouse_released = poll.mouse_released;
            self.play_hint(cx);
            self.snap = poll.snap;
            self.view_mode = poll.view_mode;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub fn refresh_entities(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let generation = self.generation;
        let detect = crate::icons::detection_types(self.schema.component_paths());
        let folders = self.schema.component_paths().any(|path| path == crate::brp::EDITOR_FOLDER);
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.list_entities(&detect, folders) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                // La prima lettura, riuscita o no, chiude il caricamento.
                if this.loading == Loading::Scene {
                    this.loading = Loading::Done;
                    cx.notify();
                }
                match result {
                    Ok(entities) => {
                        this.entities = entities;
                        if let Some(selected) = this.selected
                            && !this.entities.iter().any(|row| row.id == selected)
                        {
                            this.selected = None;
                            this.details = None;
                        }
                        cx.notify();
                    }
                    Err(err) => this.log.editor(Level::Warn, trf("Reading entities failed: {error}", &[("error", &format!("{err:#}"))])),
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn refresh_details(&mut self, cx: &mut Context<Self>) {
        self.last_details = Instant::now();
        let (Some(client), Some(entity)) = (self.client.clone(), self.selected) else {
            if self.details.take().is_some() {
                cx.notify();
            }
            return;
        };
        if self.details_in_flight {
            return;
        }
        self.details_in_flight = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.entity_components(entity) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.details_in_flight = false;
                // La selezione può essere cambiata mentre la richiesta era in volo.
                if this.selected != Some(entity) {
                    this.refresh_details(cx);
                    return;
                }
                match result {
                    Ok(components) => {
                        this.details = Some(Details { entity, components });
                        cx.notify();
                    }
                    Err(err) => this.note_failure(err, cx),
                }
            })
            .ok();
        })
        .detach();
    }


    /// Esegue una chiamata BRP in background e, se riesce, `then` sul thread UI.
    pub(crate) fn run_brp<R: Send + 'static>(
        &mut self,
        what: &'static str,
        cx: &mut Context<Self>,
        call: impl FnOnce(&BrpClient) -> Result<R> + Send + 'static,
        then: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            self.log.editor(Level::Warn, trf("{what}: the level is still loading", &[("what", &tr(what))]));
            cx.notify();
            return;
        };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { call(&client) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(value) => then(this, value, cx),
                    Err(err) => {
                        this.log.editor(Level::Error, format!("{}: {err:#}", tr(what)));
                        // Gli altri si vedono da sé: il comando non ha avuto effetto.
                        if matches!(what, "Saving the scene" | "Loading the scene" | "New Scene" | "New scene" | "Save Effect" | "Place Asset" | "Assign Material" | "Play" | "Add Terrain" | "Import Heightmap") {
                            Toast::error(trf("{what} failed", &[("what", &tr(what))])).text(format!("{err:#}")).show_log().show(cx);
                        }
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Modifica di un campo dall'inspector: la scrive nel gioco e, se riesce,
    /// la registra per l'annulla.
    pub fn edit_field(&mut self, edit: Edit, cx: &mut Context<Self>) {
        let (entity, component, path, value) = (edit.entity, edit.component.clone(), edit.path.clone(), edit.after.clone());
        // L'Outliner mostra lo script Tarsia accanto al nome: si rilegge.
        let script = component.ends_with("::TarsiaScript");
        self.run_brp(
            "Edit",
            cx,
            move |client| client.write_field(entity, &component, &path, value),
            move |this, (), cx| {
                this.undo.record(Command::Write(edit));
                this.refresh_details(cx);
                if script {
                    this.refresh_entities(cx);
                }
                cx.notify();
            },
        );
    }

    /// Scrive un valore senza registrarlo per l'annulla: serve mentre si
    /// trascina un campo numerico (al rilascio [`Self::edit_field`] registra
    /// una sola modifica).
    pub fn preview_field(&mut self, entity: u64, component: String, path: String, value: serde_json::Value, cx: &mut Context<Self>) {
        self.run_brp("Edit", cx, move |client| client.write_field(entity, &component, &path, value), |_, (), _| {});
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        self.run_brp("Simulation", cx, move |client| client.set_paused(paused), |_, _, _| {});
        cx.notify();
    }

    pub fn set_gizmo_mode(&mut self, mode: GizmoMode, cx: &mut Context<Self>) {
        self.gizmo_mode = mode;
        self.run_brp("Gizmo", cx, move |client| client.set_gizmo_mode(mode), |_, _, _| {});
        cx.notify();
    }

    /// Salva la scena; `then` solo se è riuscito.
    pub fn save_scene_then(&mut self, path: PathBuf, then: impl FnOnce(&mut App) + 'static, cx: &mut Context<Self>) {
        let text = path.to_string_lossy().into_owned();
        self.run_brp(
            "Saving the scene",
            cx,
            move |client| client.save_scene(&text),
            move |this, saved, cx| {
                this.log.editor(Level::Info, trf("Scene saved to {path} ({count} entities)", &[("path", &path.display()), ("count", &saved.entities)]));
                if !saved.skipped_components.is_empty() {
                    this.log.editor(
                        Level::Warn,
                        trf("Components that cannot be serialized were not saved: {names}", &[("names", &saved.skipped_components.join(", "))]),
                    );
                }
                this.first_level_starts_the_game(&path, cx);
                this.scene_is_file(path, cx);
                this.saved_changes = this.undo.changes();
                this.forget_saved_copy(cx);
                cx.notify();
                cx.defer(then);
            },
        );
    }

    /// Il primo livello salvato nel Content diventa quello con cui parte il
    /// gioco fuori dall'editor: senza, il gioco distribuito non ne apre nessuno.
    pub(crate) fn first_level_starts_the_game(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let project = ProjectState::global(cx);
        let state = project.read(cx);
        if state.start_level().is_some() {
            return;
        }
        let Some(logical) = state.current.as_ref().and_then(|open| path.strip_prefix(open.content_dir()).ok()).map(|path| path.to_string_lossy().replace('\\', "/")) else {
            return;
        };
        if project.update(cx, |state, cx| state.set_start_level(Some(logical.clone()), cx)).is_ok() {
            crate::toasts::Toast::info(tr("Start level set"))
                .text(trf("The game opens with {name} when it runs on its own and when it is packaged. Change it from the Content Browser (right click on a level).", &[("name", &crate::project::file_name(&logical))]))
                .show(cx);
        }
    }

    /// La scena corrente è quella su disco (dopo un salvataggio o un caricamento).
    pub fn mark_saved(&mut self) {
        self.saved_changes = self.undo.changes();
    }

    /// Il file del livello aperto è stato cancellato: la scena resta aperta,
    /// senza file e da salvare (titolo e barra di stato non lo nominano più).
    pub fn scene_file_deleted(&mut self, cx: &mut Context<Self>) {
        self.scene_is_new();
        self.saved_changes = self.undo.changes().wrapping_add(1);
        self.log.editor(Level::Warn, tr("The open level was deleted: save it again to keep it").to_string());
        cx.notify();
    }

    /// Ci sono modifiche alla scena non ancora salvate.
    pub fn has_unsaved_changes(&self) -> bool {
        self.undo.changes() != self.saved_changes
    }

    pub fn load_scene(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let text = path.to_string_lossy().into_owned();
        self.run_brp(
            "Loading the scene",
            cx,
            move |client| client.load_scene(&text),
            move |this, loaded, cx| {
                this.log.editor(Level::Info, trf("Scene loaded from {path} ({count} entities)", &[("path", &path.display()), ("count", &loaded.entities)]));
                this.scene_is_file(path, cx);
                this.empty_folders.clear();
                this.saved_changes = this.undo.changes();
                this.scene_touched();
                // Le entità di prima non esistono più.
                this.forget_world(cx);
                cx.notify();
            },
        );
    }

    /// Una scena vuota, con una luce e una camera.
    pub fn new_scene(&mut self, cx: &mut Context<Self>) {
        self.run_brp("New Scene", cx, |client| client.new_scene(), |this, _, cx| {
            this.log.editor(Level::Info, tr("New scene").to_string());
            this.scene_is_new();
            this.empty_folders.clear();
            this.saved_changes = this.undo.changes();
            this.scene_touched();
            this.set_selection(Vec::new(), cx);
            this.forget_world(cx);
            cx.notify();
        });
    }

    /// La camera dell'editor inquadra la selezione. Giocando la vista è del gioco.
    pub fn frame_selection(&mut self, cx: &mut Context<Self>) {
        if !self.playing && !self.selection.is_empty() {
            self.run_brp("Frame Selected", cx, |client| client.frame_selection(), |_, _, _| {});
        }
    }

    pub fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log.clear();
        cx.notify();
    }

    /// Il client BRP del gioco attuale, se il processo è partito.
    /// Cresce a ogni riavvio del gioco: chi tiene dati del gioco li scarta.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Una riga dell'editor nell'Output Log.
    pub fn log_editor(&mut self, level: Level, message: impl Into<String>) {
        self.log.editor(level, message.into());
    }

    pub fn client(&self) -> Option<Arc<BrpClient>> {
        self.client.clone()
    }

    pub fn brp_port(&self) -> Option<u16> {
        self.game.as_ref().map(|game| game.brp_port)
    }

    pub fn display_name(&self, entity: u64) -> String {
        self.entities
            .iter()
            .find(|row| row.id == entity)
            .and_then(|row| row.name.clone())
            .unwrap_or_else(|| brp::entity_label(entity))
    }
}

/// Nel thread di build: `cargo build` del crate in `dir`.
fn build_game(
    dir: &std::path::Path,
    config: oxide_project::BuildConfiguration,
    tracy: bool,
    running: Option<std::time::SystemTime>,
    sender: &mpsc::Sender<BuildMessage>,
) -> std::result::Result<Option<Built>, BuildError> {
    run_build(dir, config, tracy, running, sender).unwrap_or_else(|err| Err(BuildError { errors: 0, text: format!("{err:#}") }))
}

fn run_build(
    dir: &std::path::Path,
    config: oxide_project::BuildConfiguration,
    tracy: bool,
    running: Option<std::time::SystemTime>,
    sender: &mpsc::Sender<BuildMessage>,
) -> Result<std::result::Result<Option<Built>, BuildError>> {
    use oxide_devloop::cargo::{self, BuildEvent};
    use oxide_project::BuildConfiguration;
    let project = cargo::Project::open(dir, None)?;
    // Un progetto creato prima del profilo `development` non lo ha nel suo
    // Cargo.toml: si compila in Debug e lo si dice.
    let mut config = config;
    if config == BuildConfiguration::Development {
        let manifest = std::fs::read_to_string(project.workspace_root.join("Cargo.toml")).unwrap_or_default();
        if !manifest.contains("[profile.development]") {
            let _ = sender.send(BuildMessage::Diagnostic(
                Level::Warn,
                "the game's Cargo.toml has no [profile.development]: building in Debug (copy the profile from the project template)".to_owned(),
            ));
            config = BuildConfiguration::Debug;
            let _ = sender.send(BuildMessage::Config(config));
        }
    }
    let mut options = match config {
        BuildConfiguration::Debug => cargo::BuildOptions::default(),
        BuildConfiguration::Development => cargo::BuildOptions { profile: Some("development".to_owned()), ..Default::default() },
        BuildConfiguration::Release => cargo::BuildOptions { release: true, ..Default::default() },
    };
    // Tracy: la feature del runtime, che il gioco ha fra le dipendenze dirette.
    if tracy {
        options.features.push("oxide_runtime/tracy".to_owned());
    }
    let outcome = cargo::build(&project, &options, |event| {
        let message = match event {
            BuildEvent::Progress(line) => BuildMessage::Progress(line.trim().to_owned()),
            BuildEvent::Percent(percent) => BuildMessage::Percent(percent),
            BuildEvent::Diagnostic(diagnostic) => {
                let level = match diagnostic.level {
                    oxide_devloop::Level::Error | oxide_devloop::Level::Ice => Level::Error,
                    oxide_devloop::Level::Warning => Level::Warn,
                    _ => Level::Info,
                };
                BuildMessage::Diagnostic(level, diagnostic.one_line())
            }
        };
        let _ = sender.send(message);
    })?;
    if !outcome.success {
        let errors = outcome.errors().count();
        return Ok(Err(BuildError { errors, text: if errors == 1 { "1 error".into() } else { format!("{errors} errors") } }));
    }
    let executable = outcome.executable.ok_or_else(|| anyhow::anyhow!("cargo did not produce an executable"))?;
    let _ = sender.send(BuildMessage::Progress(format!(
        "Built {} in {:.1} s",
        executable.display(),
        outcome.duration.as_secs_f64()
    )));
    let time = std::fs::metadata(&executable)?.modified()?;
    if running == Some(time) {
        return Ok(Ok(None));
    }
    let folder = executable.parent().context("the executable has no folder")?;
    let staged = oxide_devloop::process::stage_executable(&executable, folder)?;
    Ok(Ok(Some(Built { executable: staged, time })))
}

/// Build del gioco, hot reload e asset del progetto.
impl Session {
    /// Righe della build in corso; a build finita lancia il gioco (o aspetta l'import).
    fn drain_build(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(receiver) = &self.build else { return false };
        let mut changed = false;
        let mut done = None;
        while let Ok(message) = receiver.try_recv() {
            changed = true;
            match message {
                BuildMessage::Progress(line) if line.is_empty() => {}
                BuildMessage::Progress(line) => {
                    self.log.editor(Level::Info, format!("cargo: {line}"));
                    if matches!(self.state, GameState::Building(_)) {
                        self.state = GameState::Building(line);
                    }
                }
                BuildMessage::Percent(percent) => self.level.code = Code::Compiling(Some(percent)),
                BuildMessage::Diagnostic(level, text) => self.log.editor(level, text),
                BuildMessage::Config(config) => self.build_config = Some(config),
                BuildMessage::Done(result) => done = Some(result),
            }
        }
        if let Some(result) = done {
            self.build = None;
            self.compile_finished(result, cx);
        }
        changed
    }

    /// While the game compiles, a toast that cannot be closed asks the user to
    /// wait, with the building animation and the progress; it goes away by
    /// itself when the build ends (the result has its own messages).
    fn sync_compile_toast(&mut self, cx: &mut Context<Self>) {
        use crate::toasts::{Toast, Toasts};
        let compiling = match self.level.code {
            Code::Compiling(percent) => Some(percent),
            _ => None,
        };
        match (compiling, self.compile_toast) {
            (Some(percent), id) => {
                let toast = Toast::info(tr("Compiling the game"))
                    .text(tr("Please wait until the build is complete: the level reloads by itself when it is ready."))
                    .progress(percent.map(|percent| f32::from(percent) / 100.))
                    .persistent()
                    .building();
                match id {
                    Some(id) => {
                        // Only when the progress changes: a replace redraws the toast.
                        if self.compile_toast_percent != Some(percent) {
                            toast.replace(id, cx);
                        }
                    }
                    None => self.compile_toast = Some(toast.show(cx)),
                }
                self.compile_toast_percent = Some(percent);
            }
            (None, Some(id)) => {
                self.compile_toast = None;
                self.compile_toast_percent = None;
                Toasts::global(cx).update(cx, |toasts, cx| toasts.remove(id, cx));
            }
            (None, None) => {}
        }
    }

    /// Che cosa succede, detto a chi usa l'editor.
    pub fn status(&self) -> (SharedString, Status) {
        match self.level.code {
            Code::Compiling(None) => return (tr("Compiling…"), Status::Busy),
            Code::Compiling(Some(percent)) => return (trf("Compiling… ({percent}%)", &[("percent", &percent)]).into(), Status::Busy),
            Code::Failed(1) => return (tr("Compile failed: 1 error"), Status::Problem),
            Code::Failed(errors) if errors > 1 => return (trf("Compile failed: {count} errors", &[("count", &errors)]).into(), Status::Problem),
            Code::Failed(_) => return (tr("Compile failed"), Status::Problem),
            Code::UpToDate | Code::Changed => {}
        }
        match self.state {
            GameState::Connected if !self.level_shown() => (tr("Loading level…"), Status::Busy),
            GameState::Connected if self.playing => (tr("Playing"), Status::Playing),
            GameState::Connected | GameState::NotStarted => (tr("Ready"), Status::Ready),
            GameState::Incompatible(_) => (tr("This project uses another version of OxideEngine"), Status::Problem),
            GameState::Exited(_) | GameState::Failed(_) => (tr("The level could not be loaded"), Status::Problem),
            GameState::Building(_) | GameState::WaitingForAssets | GameState::Starting => (tr("Loading level…"), Status::Busy),
        }
    }

    /// `true` while the game compiles, waits for the assets or is being
    /// replaced by the new build.
    pub fn is_building(&self) -> bool {
        self.build.is_some() || self.pending_launch.is_some() || self.switching
    }

    /// Hot reload: il gioco rilegge il manifest e ricarica gli asset cambiati.
    pub fn reload_assets(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if !self.state.is_connected() {
            return;
        }
        let count = paths.len();
        self.run_brp(
            "Hot reload",
            cx,
            move |client| client.reload_assets(&paths),
            move |this, reloaded, cx| {
                if reloaded.reloaded.is_empty() {
                    this.log.editor(
                        Level::Info,
                        trf("Hot reload: {count} outputs changed, none loaded by the game yet", &[("count", &count)]),
                    );
                } else {
                    let list = reloaded.reloaded.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
                    let more = reloaded.reloaded.len().saturating_sub(5);
                    let list = if more > 0 { format!("{list} (+{more})") } else { list };
                    this.log.editor(
                        Level::Info,
                        trf("Hot reload: {count} assets reloaded in the game ({list})", &[
                            ("count", &reloaded.reloaded.len()),
                            ("list", &list),
                        ]),
                    );
                }
                cx.notify();
            },
        );
    }

    /// Mette nella scena un asset del progetto (trascinato dal Content
    /// Browser), con annulla. `viewport` è il punto di rilascio da 0 a 1.
    pub fn spawn_asset(&mut self, path: String, viewport: Option<[f32; 2]>, position: Option<[f32; 3]>, cx: &mut Context<Self>) {
        if self.playing {
            self.log.editor(Level::Warn, tr("Stop Play In Editor before placing assets").to_string());
            cx.notify();
            return;
        }
        let label = trf("Place {name}", &[("name", &crate::project::file_name(&path))]);
        let request = oxide_protocol::editing::SpawnAsset { path, viewport, position, name: None };
        self.run_brp(
            "Place Asset",
            cx,
            move |client| {
                let id = client.spawn_asset(&request)?;
                let group = client.serialize_entities(&[id])?;
                Ok((id, group))
            },
            move |this, (id, group), cx| {
                this.undo.record(Command::Spawned {
                    label,
                    group: Group { data: group.data, roots: group.roots },
                    created: vec![id],
                });
                this.log.editor(Level::Info, trf("Placed entity {id}", &[("id", &id)]));
                this.refresh_entities(cx);
                this.set_selection(vec![id], cx);
            },
        );
    }
}

fn transform_json(transform: &TransformData) -> Value {
    json!({
        "translation": transform.translation,
        "rotation": transform.rotation,
        "scale": transform.scale,
    })
}

/// Operazioni di editing: selezione multipla, Play-In-Editor, entità e
/// componenti, con il loro annulla.
impl Session {
    /// Seleziona una sola entità (o nessuna).
    pub fn select(&mut self, entity: Option<u64>, cx: &mut Context<Self>) {
        self.set_selection(entity.into_iter().collect(), cx);
    }

    /// La selezione decisa nell'editor; l'ultima è la principale. Il runtime
    /// la riceve per disegnare il gizmo.
    pub fn set_selection(&mut self, selection: Vec<u64>, cx: &mut Context<Self>) {
        let mut unique: Vec<u64> = Vec::with_capacity(selection.len());
        for entity in selection {
            unique.retain(|existing| *existing != entity);
            unique.push(entity);
        }
        if self.selection == unique {
            return;
        }
        self.selection = unique.clone();
        let primary = unique.last().copied();
        if self.selected != primary {
            self.selected = primary;
            self.details = None;
            self.refresh_details(cx);
        }
        self.run_brp("Selection", cx, move |client| client.select_many(&unique), |_, _, _| {});
        cx.notify();
    }


    // ---- Play-In-Editor ---------------------------------------------------

    pub fn play(&mut self, cx: &mut Context<Self>) {
        if self.playing {
            return;
        }
        // Se il livello si chiude mentre si gioca, torna com'era adesso.
        self.copy_scene(cx, Self::start_play);
    }

    fn start_play(&mut self, cx: &mut Context<Self>) {
        self.run_brp("Play", cx, |client| client.play_start(), |this, (), cx| {
            this.level_parked();
            this.playing = true;
            this.paused = false;
            if std::mem::take(&mut this.show_pending) {
                this.send_show_mode(true, cx);
            }
            this.play_hint(cx);
            // Si gioca nel viewport: se davanti c'è un altro documento, si passa al livello.
            cx.defer(|cx| {
                if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
                    workspace.update(cx, |workspace, cx| workspace.focus_document(None, cx));
                }
            });
            this.log.editor(Level::Info, tr("Play in editor started").to_string());
            cx.notify();
        });
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.show_pending = false;
        if !self.playing {
            return;
        }
        self.run_brp("Stop", cx, |client| client.play_stop(), |this, recovered, cx| {
            this.playing = false;
            // The game ends show mode with Play.
            this.show_on = false;
            this.paused = true;
            this.level_back(recovered.entities.into_iter().collect(), cx);
            this.play_hint(cx);
            this.log.editor(Level::Info, tr("Play in editor stopped: the scene is back as it was").to_string());
            cx.notify();
        });
    }

    /// F8: si stacca dalla camera del gioco, o ci torna. Solo in Play.
    pub fn toggle_eject(&mut self, cx: &mut Context<Self>) {
        let view = oxide_protocol::editing::PlayView { ejected: Some(!self.ejected), mouse_released: None };
        self.set_play_view(view, cx);
    }

    /// Shift+F1: il mouse torna all'editor, il gioco continua a girare.
    pub fn release_mouse(&mut self, cx: &mut Context<Self>) {
        self.set_play_view(oxide_protocol::editing::PlayView { ejected: None, mouse_released: Some(true) }, cx);
    }

    fn set_play_view(&mut self, view: oxide_protocol::editing::PlayView, cx: &mut Context<Self>) {
        if !self.playing {
            return;
        }
        // Lo stato nuovo arriva con il poll successivo.
        let wants_back = view.ejected == Some(false);
        self.run_brp("Play", cx, move |client| client.play_view(view), move |this, view, cx| {
            if wants_back && view.ejected == Some(true) {
                this.viewport_hint(tr("The level has no camera to go back to").to_string(), cx);
            }
        });
    }

    /// Dice nel viewport che cosa si controlla e come tornare indietro.
    fn play_hint(&mut self, cx: &mut Context<Self>) {
        let now = (self.playing, self.ejected, self.mouse_released);
        if now == std::mem::replace(&mut self.hinted, now) {
            return;
        }
        let key = |id: &str| {
            crate::actions::find(id)
                .and_then(|command| crate::actions::keystroke_for(command, cx))
                .map(|key| crate::workspace::display_keystroke(&key).to_string())
                .unwrap_or_else(|| "—".to_owned())
        };
        let text = match now {
            (false, ..) => String::new(),
            (_, true, _) => trf("Free camera  |  {key} to return to the player", &[("key", &key("play.eject"))]),
            (_, _, true) => tr("Mouse released  |  click to play").to_string(),
            _ => trf("{mouse} to free the mouse  |  {eject} for a free camera", &[("mouse", &key("play.release_mouse")), ("eject", &key("play.eject"))]),
        };
        self.viewport_hint(text, cx);
    }

    fn viewport_hint(&mut self, text: String, cx: &mut Context<Self>) {
        self.run_brp("Play", cx, move |client| client.call(oxide_protocol::editing::methods::VIEW_HINT, Some(serde_json::json!({ "text": text }))).map(|_| ()), |_, _, _| {});
    }

    /// Le entità di prima non esistono più (Play, Stop, scena caricata).
    fn forget_world(&mut self, cx: &mut Context<Self>) {
        self.undo.clear();
        self.selection.clear();
        self.selected = None;
        self.details = None;
        self.refresh_entities(cx);
    }

    // ---- Entità -------------------------------------------------------------

    pub fn create_entity(&mut self, kind: EntityKind, parent: Option<u64>, cx: &mut Context<Self>) {
        let label = trf("Add {kind}", &[("kind", &tr(kind.label()))]);
        self.run_brp(
            "Add",
            cx,
            move |client| {
                let id = client.create_entity(kind, parent)?;
                let group = client.serialize_entities(&[id])?;
                Ok((id, group))
            },
            move |this, (id, group), cx| {
                this.undo.record(Command::Spawned {
                    label,
                    group: Group { data: group.data, roots: group.roots },
                    created: vec![id],
                });
                this.refresh_entities(cx);
                this.set_selection(vec![id], cx);
                // Un terreno si crea per modellarlo.
                if kind == EntityKind::Terrain {
                    crate::workspace::Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(crate::panels::PanelKind::Landscape, cx));
                }
            },
        );
    }

    pub fn duplicate(&mut self, entities: Vec<u64>, cx: &mut Context<Self>) {
        if entities.is_empty() {
            return;
        }
        self.run_brp(
            "Duplicate",
            cx,
            move |client| {
                let group = client.serialize_entities(&entities)?;
                let spawned = client.spawn_entities(&SpawnEntities {
                    data: group.data.clone(),
                    roots: group.roots.clone(),
                    offset: None,
                })?;
                Ok((group, spawned))
            },
            |this, (group, spawned), cx| {
                let created: Vec<u64> = spawned.roots.iter().map(|(_, new)| *new).collect();
                this.undo.record(Command::Spawned {
                    label: tr("Duplicate").to_string(),
                    group: Group { data: group.data, roots: group.roots },
                    created: created.clone(),
                });
                this.refresh_entities(cx);
                this.set_selection(created, cx);
            },
        );
    }

    pub fn delete(&mut self, entities: Vec<u64>, cx: &mut Context<Self>) {
        if entities.is_empty() {
            return;
        }
        self.run_brp(
            "Delete",
            cx,
            move |client| client.despawn_entities(&entities),
            |this, group, cx| {
                this.undo.record(Command::Despawned {
                    label: tr("Delete").to_string(),
                    group: Group { data: group.data, roots: group.roots },
                    alive: Vec::new(),
                });
                this.set_selection(Vec::new(), cx);
                this.refresh_entities(cx);
            },
        );
    }

    pub fn copy(&mut self, entities: Vec<u64>, cx: &mut Context<Self>) {
        if entities.is_empty() {
            return;
        }
        self.run_brp("Copy", cx, move |client| client.serialize_entities(&entities), |this, group, cx| {
            this.log.editor(Level::Info, trf("Copied {count} entities", &[("count", &group.roots.len())]));
            this.clipboard = Some(group);
            cx.notify();
        });
    }

    /// Incolla le entità copiate sotto lo stesso genitore degli originali
    /// (se esiste ancora), nella stessa posizione, come Unreal.
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(group) = self.clipboard.clone() else {
            return;
        };
        self.run_brp(
            "Paste",
            cx,
            move |client| {
                let spawned = client.spawn_entities(&SpawnEntities {
                    data: group.data.clone(),
                    roots: group.roots.clone(),
                    offset: None,
                })?;
                Ok((group, spawned))
            },
            |this, (group, spawned), cx| {
                let created: Vec<u64> = spawned.roots.iter().map(|(_, new)| *new).collect();
                this.undo.record(Command::Spawned {
                    label: tr("Paste").to_string(),
                    group: Group { data: group.data, roots: group.roots },
                    created: created.clone(),
                });
                this.refresh_entities(cx);
                this.set_selection(created, cx);
            },
        );
    }

    pub fn rename(&mut self, entity: u64, name: String, cx: &mut Context<Self>) {
        let before = self.entities.iter().find(|row| row.id == entity).and_then(|row| row.name.clone());
        if before.as_deref() == Some(name.as_str()) || name.trim().is_empty() {
            return;
        }
        self.edit_field(
            Edit {
                label: tr("Rename").to_string(),
                entity,
                component: brp::NAME.into(),
                path: String::new(),
                before: before.map(Value::String).unwrap_or(Value::Null),
                after: Value::String(name),
            },
            cx,
        );
    }

    /// Cambia genitore (o rende radici con `None`) mantenendo la posizione nel mondo.
    pub fn reparent(&mut self, entities: Vec<u64>, parent: Option<u64>, cx: &mut Context<Self>) {
        let before: std::collections::HashMap<u64, Option<u64>> = self
            .entities
            .iter()
            .filter(|row| entities.contains(&row.id))
            .map(|row| (row.id, row.parent))
            .collect();
        self.run_brp(
            "Reparent",
            cx,
            move |client| client.reparent(&entities, parent),
            move |this, changed, cx| {
                let previous = changed.iter().map(|entity| before.get(entity).copied().flatten()).collect();
                this.undo.record(Command::Reparent {
                    label: tr("Change Parent").to_string(),
                    entities: changed,
                    before: previous,
                    after: parent,
                });
                this.refresh_entities(cx);
            },
        );
    }

    // ---- Live -------------------------------------------------------------

    /// The level patches that run in the open level (saved with it), with undo.
    pub fn set_level_patches(&mut self, patches: Vec<String>, cx: &mut Context<Self>) {
        self.run_brp(
            "Level Patches",
            cx,
            move |client| level_patches_call(&client, patches),
            |this, (result, group), cx| {
                this.record_level_patches(result, group, cx);
            },
        );
    }

    /// The undo step of a change of the level's patches made in the game.
    pub fn record_level_patches(&mut self, result: oxide_protocol::live::LevelPatchesResult, group: Option<oxide_protocol::editing::SerializedEntities>, cx: &mut Context<Self>) {
        let label = tr("Level Patches").to_string();
        match group.filter(|_| result.created) {
            Some(group) => self.undo.record(Command::Spawned { label, group: Group { data: group.data, roots: group.roots }, created: vec![result.entity] }),
            None => self.undo.record(Command::Write(Edit {
                label,
                entity: result.entity,
                component: oxide_protocol::live::LEVEL_PATCHES_COMPONENT.to_owned(),
                path: String::new(),
                before: serde_json::json!({ "patches": result.before }),
                after: serde_json::json!({ "patches": result.patches }),
            })),
        }
        self.refresh_entities(cx);
        cx.notify();
    }

    // ---- Componenti ---------------------------------------------------------

    pub fn add_component(&mut self, entity: u64, component: String, cx: &mut Context<Self>) {
        let type_path = component.clone();
        self.run_brp(
            "Add Component",
            cx,
            move |client| client.add_default_component(entity, &type_path),
            move |this, value, cx| {
                this.undo.record(Command::AddComponent { entity, component, value });
                this.refresh_details(cx);
                this.refresh_entities(cx);
            },
        );
    }

    pub fn remove_component(&mut self, entity: u64, component: String, cx: &mut Context<Self>) {
        // Il valore per l'annulla si legge dal gioco, subito prima di toglierlo:
        // non dipende da che cosa mostra il pannello Details.
        let type_path = component.clone();
        self.run_brp(
            "Remove Component",
            cx,
            move |client| {
                let result = client.call(
                    "world.get_components",
                    Some(serde_json::json!({ "entity": entity, "components": [type_path.clone()], "strict": false })),
                )?;
                let value = result
                    .get("components")
                    .and_then(|components| components.get(&type_path))
                    .cloned()
                    .ok_or_else(|| anyhow::anyhow!("{type_path} cannot be removed: its value is not readable"))?;
                client.remove_component(entity, &type_path)?;
                Ok(value)
            },
            move |this, value, cx| {
                this.undo.record(Command::RemoveComponent { entity, component, value });
                this.refresh_details(cx);
                this.refresh_entities(cx);
            },
        );
    }

    // ---- Viewport -----------------------------------------------------------

    pub fn set_snap(&mut self, snap: Snap, cx: &mut Context<Self>) {
        self.snap = snap;
        self.run_brp("Snap", cx, move |client| client.set_snap(snap), |_, _, _| {});
        cx.notify();
    }

    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.view_mode = mode;
        self.run_brp("View Mode", cx, move |client| client.set_view_mode(mode), |_, _, _| {});
        cx.notify();
    }

    /// Come si disegna il viewport. È una preferenza: la scena non cambia.
    pub fn set_view_quality(&mut self, quality: ViewQuality, cx: &mut Context<Self>) {
        crate::settings::update(cx, |settings| settings.view_quality = quality);
        self.send_view_quality(cx);
        cx.notify();
    }

    fn send_view_quality(&mut self, cx: &mut Context<Self>) {
        let quality = crate::settings::Settings::global(cx).view_quality;
        self.run_brp("Viewport Quality", cx, move |client| client.set_view_quality(quality), |_, _, _| {});
    }

    /// La velocità scelta nella barra del viewport o via controllo remoto.
    pub fn set_camera_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        self.remember_camera_speed(speed, cx);
        self.send_camera_speed(cx);
    }

    fn send_camera_speed(&mut self, cx: &mut Context<Self>) {
        let speed = self.camera_speed;
        self.run_brp("Camera Speed", cx, move |client| client.set_camera_speed(speed), |_, _, _| {});
    }

    /// Resta per la prossima sessione. Con la rotellina e lo slider cambia di
    /// continuo: si scrive nelle preferenze quando si ferma.
    fn remember_camera_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        self.camera_speed = oxide_protocol::editing::CameraSpeed::clamp(speed);
        let speed = self.camera_speed;
        self.camera_speed_save = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            cx.update(|cx| crate::settings::update(cx, |settings| settings.camera_speed = speed));
        }));
        cx.notify();
    }

    pub fn shows(&self, item: ShowItem) -> bool {
        self.show.contains(&item)
    }

    /// Mostra o nasconde un aiuto visivo del viewport (menu Show).
    pub fn set_show(&mut self, item: ShowItem, visible: bool, cx: &mut Context<Self>) {
        self.show.retain(|shown| *shown != item);
        if visible {
            self.show.push(item);
        }
        self.send_show(item, cx);
        cx.notify();
    }

    fn send_show(&mut self, item: ShowItem, cx: &mut Context<Self>) {
        let visible = self.shows(item);
        let (method, params) = match item {
            ShowItem::Colliders => (oxide_protocol::methods::PHYSICS_DEBUG_DRAW, serde_json::json!({ "enabled": visible })),
            ShowItem::Navmesh => (oxide_protocol::gameplay::methods::NAV_DEBUG_DRAW, serde_json::json!({ "enabled": visible })),
            ShowItem::Grid | ShowItem::Gizmos | ShowItem::Skeletons => (
                oxide_protocol::editing::methods::VIEW_SET_SHOW,
                serde_json::json!({ "grid": self.shows(ShowItem::Grid), "gizmos": self.shows(ShowItem::Gizmos), "skeletons": self.shows(ShowItem::Skeletons) }),
            ),
        };
        self.run_brp("Show", cx, move |client| client.call(method, Some(params)).map(|_| ()), |_, _, _| {});
    }

    /// Le scorciatoie premute con il viewport a fuoco. La finestra perde il
    /// fuoco interno (un campo di testo, un grafo): il comando è per la scena.
    fn run_viewport_keystrokes(&self, keystrokes: Vec<String>, playing: bool, cx: &mut Context<Self>) {
        for text in keystrokes {
            let Some(command) = crate::actions::for_viewport_keystroke(&text, playing, cx) else { continue };
            cx.defer(move |cx| {
                if let Some(window) = cx.active_window() {
                    window.update(cx, |_, window, cx| window.blur(cx)).ok();
                }
                crate::actions::run(command.id, cx);
            });
        }
    }

    /// Mostra o nasconde l'overlay delle statistiche nel viewport.
    pub fn set_stats_overlay(&mut self, mode: oxide_protocol::profiler::OverlayMode, cx: &mut Context<Self>) {
        self.stats_overlay = mode;
        self.run_brp(
            "Stats Overlay",
            cx,
            move |client| client.call(oxide_protocol::profiler::methods::OVERLAY, Some(serde_json::json!({ "mode": mode }))).map(|_| ()),
            |_, _, _| {},
        );
        cx.notify();
    }

    fn refresh_stats(&mut self, cx: &mut Context<Self>) {
        self.last_stats = Instant::now();
        let Some(client) = self.client.clone() else { return };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.stats() }).await;
            this.update(cx, |this, cx| {
                if this.generation == generation
                    && let Ok(stats) = result
                {
                    // Il timeout delle chiamate segue la velocità del gioco.
                    if let (Some(client), Some(ms)) = (this.client.as_ref(), stats.frame_time) {
                        client.set_frame_time(ms);
                    }
                    this.stats = Some(stats);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Un terreno nuovo nel livello.
    pub fn create_terrain(&mut self, request: terrain::CreateTerrain, cx: &mut Context<Self>) {
        self.run_brp(
            "Add Terrain",
            cx,
            move |client| client.create_terrain(&request),
            |this, (id, group), cx| {
                this.undo.record(Command::Spawned { label: tr("Add Terrain").to_string(), group: Group { data: group.data, roots: group.roots }, created: vec![id] });
                this.refresh_entities(cx);
                this.set_selection(vec![id], cx);
            },
        );
    }

    pub fn import_heightmap(&mut self, request: terrain::ImportHeightmap, cx: &mut Context<Self>) {
        self.run_brp(
            "Import Heightmap",
            cx,
            move |client| client.edit_terrain(terrain::methods::IMPORT, serde_json::to_value(request)?),
            |this, edit, cx| {
                if let Some(edit) = edit {
                    this.record_terrain(edit, cx);
                }
            },
        );
    }

    /// Una modifica del terreno già fatta dal gioco entra nella storia.
    pub fn record_terrain(&mut self, edit: terrain::TerrainEdit, cx: &mut Context<Self>) {
        self.undo.record(Command::Terrain(edit));
        cx.notify();
    }

    // ---- Annulla / ripeti ---------------------------------------------------

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.undo.begin_undo() {
            self.run_history(command, true, cx);
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.undo.begin_redo() {
            self.run_history(command, false, cx);
        }
    }

    fn run_history(&mut self, command: Command, undo: bool, cx: &mut Context<Self>) {
        let label = command.label();
        let message = if undo {
            trf("Undo: {label}", &[("label", &label)])
        } else {
            trf("Redo: {label}", &[("label", &label)])
        };
        self.log.editor(Level::Info, message);
        let Some(client) = self.client.clone() else {
            self.undo.abort(command, undo);
            return;
        };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut command = command;
                    let mut remap = HashMap::new();
                    let outcome = execute(&client, &mut command, undo, &mut remap);
                    (command, remap, outcome)
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let (command, remap, outcome) = result;
                match outcome {
                    Ok(()) => {
                        if let Some(folders) = command.empty_folders(undo) {
                            this.empty_folders = folders.clone();
                        }
                        if undo {
                            this.undo.finish_undo(command);
                        } else {
                            this.undo.finish_redo(command);
                        }
                        this.undo.remap(&remap);
                    }
                    Err(err) => {
                        this.log.editor(Level::Error, trf("Undo/Redo failed: {error}", &[("error", &format!("{err:#}"))]));
                        // Il terreno è stato ricaricato: la sua storia di prima non c'è
                        // più, e tenerla fermerebbe quella di tutto il resto.
                        match command {
                            Command::Terrain(_) => this.undo.unlock(),
                            command => this.undo.abort(command, undo),
                        }
                    }
                }
                this.refresh_entities(cx);
                this.refresh_details(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Esegue (in background) l'annulla o il ripeti di un comando, aggiornandolo
/// con gli id nuovi delle entità ricreate e raccogliendo la corrispondenza
/// vecchio → nuovo in `remap`.
fn execute(client: &BrpClient, command: &mut Command, undo: bool, remap: &mut HashMap<u64, u64>) -> Result<()> {
    match command {
        Command::Write(edit) => {
            let value = if undo { edit.before.clone() } else { edit.after.clone() };
            client.write_field(edit.entity, &edit.component, &edit.path, value)
        }
        Command::Batch { commands, .. } => {
            if undo {
                commands.iter_mut().rev().try_for_each(|command| execute(client, command, undo, remap))
            } else {
                commands.iter_mut().try_for_each(|command| execute(client, command, undo, remap))
            }
        }
        Command::Spawned { group, created, .. } => {
            if undo {
                let removed = client.despawn_entities(created)?;
                *group = Group { data: removed.data, roots: removed.roots };
                created.clear();
            } else {
                let spawned = client.spawn_entities(&SpawnEntities {
                    data: group.data.clone(),
                    roots: group.roots.clone(),
                    offset: None,
                })?;
                *created = spawned.roots.iter().map(|(_, new)| *new).collect();
                remap.extend(spawned.all);
            }
            Ok(())
        }
        Command::Despawned { group, alive, .. } => {
            if undo {
                let spawned = client.spawn_entities(&SpawnEntities {
                    data: group.data.clone(),
                    roots: group.roots.clone(),
                    offset: None,
                })?;
                *alive = spawned.roots.iter().map(|(_, new)| *new).collect();
                remap.extend(spawned.all);
            } else {
                let removed = client.despawn_entities(alive)?;
                *group = Group { data: removed.data, roots: removed.roots };
                alive.clear();
            }
            Ok(())
        }
        Command::Terrain(edit) => {
            let position = if undo { edit.before } else { edit.after };
            let seek = terrain::SeekTerrain { asset: edit.asset.clone(), epoch: edit.epoch, position };
            client.call(terrain::methods::SEEK, Some(serde_json::to_value(seek)?)).map(|_| ())
        }
        Command::Reparent { entities, before, after, .. } => {
            if undo {
                for (entity, parent) in entities.iter().zip(before.iter()) {
                    client.reparent(&[*entity], *parent)?;
                }
            } else {
                client.reparent(entities, *after)?;
            }
            Ok(())
        }
        Command::Folder { moves, .. } => {
            for step in moves.iter() {
                folders::set_folder(client, step.entity, if undo { step.before.as_deref() } else { step.after.as_deref() })?;
            }
            Ok(())
        }
        Command::AddComponent { entity, component, value } => {
            if undo {
                client.remove_component(*entity, component)
            } else {
                client.insert_component(*entity, component, value.clone())
            }
        }
        Command::RemoveComponent { entity, component, value } => {
            if undo {
                client.insert_component(*entity, component, value.clone())
            } else {
                client.remove_component(*entity, component)
            }
        }
    }
}

/// Materiali a grafo: assegnazione a una mesh, con annulla.
impl Session {
    /// Mette il materiale (`.oxmat` o `.oxmatinst`) sull'entità. Se ha già un
    /// `GraphMaterial` cambia solo il percorso (i parametri per entità restano).
    pub fn assign_material(&mut self, entity: u64, material: String, cx: &mut Context<Self>) {
        let component = oxide_protocol::material::GRAPH_MATERIAL;
        let name = crate::project::file_name(&material).to_owned();
        self.run_brp(
            "Assign Material",
            cx,
            move |client| {
                let before = client.entity_components(entity)?.values.into_iter().find(|(name, _)| name == component).map(|(_, value)| value);
                let request = oxide_protocol::material::Assign { entity, material: material.clone() };
                client.call(oxide_protocol::material::methods::ASSIGN, Some(serde_json::to_value(&request)?))?;
                Ok((before, material))
            },
            move |this, (before, material), cx| {
                let command = match before {
                    Some(before) => Command::Write(Edit {
                        label: trf("Assign {name}", &[("name", &name)]),
                        entity,
                        component: component.to_owned(),
                        path: ".material".to_owned(),
                        before: before.get("material").cloned().unwrap_or(Value::Null),
                        after: json!(material),
                    }),
                    None => Command::AddComponent {
                        entity,
                        component: component.to_owned(),
                        value: json!({ "material": material, "parameters": [], "textures": [] }),
                    },
                };
                this.undo.record(command);
                this.log.editor(Level::Info, trf("Assigned {name} to {entity}", &[("name", &name), ("entity", &this.display_name(entity))]));
                this.refresh_details(cx);
                cx.notify();
            },
        );
    }

    /// Mette il materiale sull'entità sotto il punto del viewport (da 0 a 1):
    /// un asset trascinato dal Content Browser.
    pub fn assign_material_at(&mut self, material: String, viewport: [f32; 2], cx: &mut Context<Self>) {
        self.run_brp(
            "Assign Material",
            cx,
            move |client| Ok((client.pick(viewport[0], viewport[1])?.entity, material)),
            |this, (entity, material), cx| match entity {
                Some(entity) => this.assign_material(entity, material, cx),
                None => {
                    this.log.editor(Level::Warn, tr("Drop the material on a mesh to assign it").to_string());
                    cx.notify();
                }
            },
        );
    }
}

/// `oxide.live.level_patches`, and the new "Live Settings" entity for undo
/// when it was made now.
pub fn level_patches_call(
    client: &BrpClient,
    patches: Vec<String>,
) -> Result<(oxide_protocol::live::LevelPatchesResult, Option<oxide_protocol::editing::SerializedEntities>)> {
    let value = client.call(oxide_protocol::live::methods::LEVEL_PATCHES, Some(serde_json::json!({ "patches": patches })))?;
    let result: oxide_protocol::live::LevelPatchesResult = serde_json::from_value(value)?;
    let group = if result.created { Some(client.serialize_entities(&[result.entity])?) } else { None };
    Ok((result, group))
}
