//! The editing session: the game process, the BRP link and the
//! state shared among the panels (entities, selection, components of the
//! selection, log, undo/redo).
//!
//! It is a global GPUI entity; the panels observe it and redraw when it
//! changes. Every BRP call runs on the background executor: the interface
//! thread never waits for the network.

use crate::i18n::{tr, trf};
use crate::brp::{self, BrpClient, EntityComponents, EntityRow};
use crate::game_process::{GameProcess, OutputLine};
use crate::project::ProjectState;
use crate::log::{Level, LogBuffer};
use crate::reflect::Schema;
use crate::toasts::Toast;
use crate::undo::{Command, Edit, UndoLog};
use crate::viewport::ViewportSync;
use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString};
use oxide_protocol::editing::{ChangeMesh, ChangedMeshes, EntityKind, MeshTarget, SerializedEntities, Snap, SpawnEntities, Stats, ViewMode, ViewQuality};
use oxide_protocol::terrain;
use oxide_protocol::{EditorPoll, GizmoMode, GizmoSpace, PROTOCOL_VERSION, TransformData};
use std::collections::HashMap;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

pub mod folders;
pub mod players;
pub mod pivot;
pub mod level;
pub mod show;
pub use level::Code;

/// The three snaps of the viewport bar, rotation and
/// scale snaps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapKind {
    Translate = 0,
    Rotate = 1,
    Scale = 2,
}

impl SnapKind {
    pub const ALL: [SnapKind; 3] = [SnapKind::Translate, SnapKind::Rotate, SnapKind::Scale];

    /// The steps of the menu, like the usual (metres, degrees, scale).
    pub fn steps(self) -> &'static [f32] {
        match self {
            SnapKind::Translate => &[0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 5.0, 10.0],
            SnapKind::Rotate => &[1.0, 5.0, 10.0, 15.0, 30.0, 45.0, 60.0, 90.0, 120.0],
            SnapKind::Scale => &[0.0625, 0.125, 0.25, 0.5, 1.0, 10.0],
        }
    }

    /// The step a snap has before anyone picks one.
    pub fn default_step(self) -> f32 {
        match self {
            SnapKind::Translate => 0.1,
            SnapKind::Rotate => 15.0,
            SnapKind::Scale => 0.25,
        }
    }

    pub fn get(self, snap: &Snap) -> Option<f32> {
        match self {
            SnapKind::Translate => snap.translate,
            SnapKind::Rotate => snap.rotate,
            SnapKind::Scale => snap.scale,
        }
    }

    pub fn set(self, snap: &mut Snap, value: Option<f32>) {
        match self {
            SnapKind::Translate => snap.translate = value,
            SnapKind::Rotate => snap.rotate = value,
            SnapKind::Scale => snap.scale = value,
        }
    }

    /// A step as the bar shows it: `0.25 m`, `15°`, `0.25`.
    pub fn format(self, step: f32) -> String {
        let text = format!("{step:.4}");
        let number = text.trim_end_matches('0').trim_end_matches('.');
        match self {
            SnapKind::Translate => format!("{number} m"),
            SnapKind::Rotate => format!("{number}°"),
            SnapKind::Scale => number.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum GameState {
    NotStarted,
    /// Compiling the project game: the last cargo line.
    Building(String),
    /// Compiled, waiting for the first asset import to finish.
    WaitingForAssets,
    Starting,
    Connected,
    /// The project uses another engine version (its protocol; 0 if unknown).
    Incompatible(u32),
    /// The process ended on its own.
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

    /// State to highlight (game crashed or unreachable).
    pub fn is_problem(&self) -> bool {
        matches!(self, Self::Incompatible(_) | Self::Exited(_) | Self::Failed(_))
    }
}

/// The color of the state in the bottom bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ready,
    Playing,
    Busy,
    Problem,
}

/// How far the game loading has got: the startup splash shows it.
/// It starts over from `Game` at every (re)start of the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loading {
    /// With a project: cargo compiles the game.
    Building,
    /// Compiled: waiting for the end of the first asset import.
    Assets,
    /// Process started, waiting for it to answer BRP.
    Game,
    /// The game answers: the reflection schema is read.
    Reflection,
    /// Connected: the scene entities are read.
    Scene,
    /// The scene is in the editor.
    Done,
}

/// The components of the selected entity, as read by the last request.
pub struct Details {
    pub entity: u64,
    pub components: EntityComponents,
}

/// A message from the thread that compiles the game.
enum BuildMessage {
    Progress(String),
    Percent(u8),
    Diagnostic(Level, String),
    /// The configuration actually used (Debug if the project does not have the
    /// `development` profile).
    Config(oxide_project::BuildConfiguration),
    /// `None`: nothing changed with respect to what is running.
    Done(Result<Option<Built>, BuildError>),
}

/// A freshly compiled executable.
struct Built {
    /// The copy to launch: cargo's one stays free for the next build.
    executable: PathBuf,
    /// When cargo wrote it.
    time: std::time::SystemTime,
}

struct BuildError {
    errors: usize,
    text: String,
    /// The build folder cannot be used: the user can choose another one.
    build_dir: bool,
}

/// Where something new goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    /// What is seen at a point of the viewport, from 0 to 1.
    Viewport([f32; 2]),
    /// On the ground at a point of the level, X and Y in metres.
    Ground([f32; 2]),
}

impl Spot {
    /// As the requests to the game have it: the viewport, the ground.
    fn split(spot: Option<Self>) -> (Option<[f32; 2]>, Option<[f32; 2]>) {
        match spot {
            Some(Self::Viewport(at)) => (Some(at), None),
            Some(Self::Ground(at)) => (None, Some(at)),
            None => (None, None),
        }
    }
}

pub struct Session {
    /// Executable indicated by hand (`--game`): no build.
    pub game_override: Option<PathBuf>,
    /// The compilation in progress.
    build: Option<Receiver<BuildMessage>>,
    level: level::Level,
    /// Compiled, to launch as soon as the first import finishes.
    pending_launch: Option<PathBuf>,
    /// A new build is replacing the running game: the scene is being copied
    /// and the old process still answers. Cleared when the process goes.
    switching: bool,
    main_hwnd: isize,
    pub state: GameState,
    pub loading: Loading,
    game: Option<GameProcess>,
    client: Option<Arc<BrpClient>>,
    /// Grows with every start: the tasks of a previous process stop on their own.
    generation: u64,
    output: Option<Receiver<OutputLine>>,
    pub log: LogBuffer,
    /// The objects of the level, also those of a large world that are not loaded.
    pub entities: Arc<Vec<EntityRow>>,
    /// The large world that is open, and how much of it is loaded.
    pub large_world: Option<oxide_protocol::mosaic::WorldPoll>,
    /// Its objects as its files say, and the revision they were read at.
    known_objects: Option<(u64, Arc<Vec<EntityRow>>)>,
    /// When the objects were asked for, and whether they are to be asked for again.
    entities_read: Option<Instant>,
    entities_stale: bool,
    entities_reading: bool,
    /// The actors that can be placed: files and code (`crate::actors`).
    pub actors: Vec<oxide_protocol::actors::ActorEntry>,
    /// Edit Pivot in progress ([`pivot`]).
    pub pivot_edit: Option<pivot::PivotEdit>,
    /// The toast that asks to wait while the game compiles.
    compile_toast: Option<crate::toasts::ToastId>,
    /// The progress the compile toast shows now.
    compile_toast_percent: Option<Option<u8>>,
    /// The Outliner folders created or left empty in this session
    /// (those with entities come from the game): see `crate::folders`.
    pub empty_folders: std::collections::BTreeSet<String>,
    /// The main entity of the selection (gizmo, Details).
    pub selected: Option<u64>,
    /// When it became the selected one.
    selected_at: Instant,
    /// The whole selection, main one included (last).
    pub selection: Vec<u64>,
    /// Play-In-Editor in corso.
    pub playing: bool,
    /// Show mode asked while Play was starting: it begins with Play.
    show_pending: bool,
    /// Show mode is on in the game.
    show_on: bool,
    /// The show started with "Launch Show Without Editor".
    launched_show: Option<show::LaunchedShow>,
    /// How many play when Play begins.
    play_players: u32,
    /// The network between them.
    play_network: oxide_protocol::net::NetSlow,
    /// The games of the players after the first, during Play.
    others: Vec<players::OtherPlayer>,
    /// The last state announced with the text in the viewport.
    hinted: (bool, bool, bool),
    /// In Play, detached from the game camera.
    pub ejected: bool,
    /// Play without a player (Simulate).
    pub simulating: bool,
    /// In Play, with the mouse released.
    pub mouse_released: bool,
    /// The camera of the level the viewport is seen through, if any.
    pub look_through: Option<u64>,
    pub snap: Snap,
    /// The step of each snap (move, rotate, scale), kept while it is off:
    /// turning it back on uses the same step.
    pub snap_steps: [f32; 3],
    /// The snap the game showed the last time it was sent again: a game that
    /// keeps showing it (one that cannot take it) is not sent it on every poll.
    snap_resent: Option<Snap>,
    /// It was said that this card draws the normal meshes: once is enough.
    told_normal_meshes: bool,
    pub view_mode: ViewMode,
    /// Speed of the viewport camera, in meters per second.
    pub camera_speed: f32,
    /// Colour and width of the selection outline, from the preferences.
    pub selection_style: oxide_protocol::editing::SelectionStyle,
    /// Saving the speed, when it stops changing.
    camera_speed_save: Option<gpui::Task<()>>,
    /// The visualizers the connected game knows how to draw ("Visualize" menu).
    pub view_modes: Vec<oxide_protocol::visualization::VisualizationInfo>,
    pub stats: Option<Stats>,
    /// Entities copied with Ctrl+C.
    pub clipboard: Option<SerializedEntities>,
    pub details: Option<Details>,
    pub schema: Arc<Schema>,
    pub undo: UndoLog,
    pub paused: bool,
    pub gizmo_mode: GizmoMode,
    /// The axes Move and Rotate work along.
    pub gizmo_space: GizmoSpace,
    pub viewport: ViewportSync,
    pub scene_path: Option<PathBuf>,
    /// The configuration the running game was compiled with.
    pub build_config: Option<oxide_project::BuildConfiguration>,
    /// The running game is compiled with Tracy.
    pub build_tracy: bool,
    /// The statistics overlay in the viewport (`stat unit` / `stat gpu`).
    pub stats_overlay: oxide_protocol::profiler::OverlayMode,
    /// The Show menu items turned on: they stay so when the game restarts.
    show: Vec<ShowItem>,
    /// Where the main selection is in the viewport (logical pixels from its
    /// top left), when it is in front of the camera: the light controls sit there.
    pub selected_on_screen: Option<[f32; 2]>,
    /// A right click on an object of the viewport, which opens its menu.
    pub context_click: Option<oxide_protocol::ContextClick>,
    /// The same menu asked for by the control API: the object, and the point as a
    /// part of the viewport.
    pub menu_asked: Option<(Option<u64>, [f32; 2])>,
    /// Console variables to pass to the game at every start (`--set`): those
    /// of the editor command line plus those set from the control
    /// API without saving them. So they stay after `game.restart`.
    pub cvar_overrides: std::collections::BTreeMap<String, String>,
    /// Every hot reload on its way to the game holds a copy
    /// (see [`Session::is_reloading`]).
    reloads: Arc<()>,
    /// What an import changed while the game was starting: it may have read the list of the
    /// assets before that.
    missed: (Vec<String>, Vec<(String, String)>),
    /// `undo.changes()` at the last save or load of the scene.
    saved_changes: u64,
    /// Revisions read since the last runtime poll.
    runtime_selection_revision: u64,
    play_revision: Option<u64>,
    last_stats: Instant,
    world_revision: Option<u64>,
    /// The changes there were when the objects were last asked for.
    entities_seen_changes: u64,
    /// Reads of the entities that failed in a row.
    failed_reads: u32,
    poll_in_flight: bool,
    details_in_flight: bool,
    last_details: Instant,
    /// Consecutive BRP errors: beyond a threshold the link is retried.
    failures: u32,
}

/// An entry of the viewport Show menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShowItem {
    Grid,
    Gizmos,
    /// The icons of lights, cameras, sounds and the other actors without a mesh.
    Icons,
    Colliders,
    Navmesh,
    Skeletons,
    /// Where motion matching wants to go, and where its clips go.
    MotionPaths,
    /// The outlines of triggers, fog volumes and reflection probes.
    Volumes,
    /// A faint outline of every zone of the level, not only of the selected ones.
    Zones,
    /// The weight of the zones painted over the ground, one colour per zone.
    ZoneWeights,
    /// Game View (G): no actor icons and no grid.
    GameView,
    /// The outline of the selected meshes and the highlight under the cursor.
    SelectionOutline,
    /// The attenuation radii of every sound, not only of the selected ones.
    AudioRadii,
    /// Every Flow domain coloured by its simulation cost.
    WaterCost,
    /// What the agents see and what hides the others.
    AiSight,
    /// The last known places of who the agents do not see.
    AiMemory,
    /// The noises, when they are made.
    AiNoises,
    /// The candidates of the last queries.
    AiQueries,
    /// The four above for every agent.
    AiAll,
}

impl ShowItem {
    pub const ALL: [ShowItem; 19] = [
        Self::Grid,
        Self::Gizmos,
        Self::Icons,
        Self::Volumes,
        Self::SelectionOutline,
        Self::AudioRadii,
        Self::WaterCost,
        Self::Colliders,
        Self::Navmesh,
        Self::Skeletons,
        Self::MotionPaths,
        Self::AiSight,
        Self::AiMemory,
        Self::AiNoises,
        Self::AiQueries,
        Self::AiAll,
        Self::Zones,
        Self::ZoneWeights,
        Self::GameView,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Gizmos => "gizmos",
            Self::Icons => "icons",
            Self::Colliders => "colliders",
            Self::Navmesh => "navmesh",
            Self::Skeletons => "skeletons",
            Self::MotionPaths => "motion_paths",
            Self::Volumes => "volumes",
            Self::Zones => "zones",
            Self::ZoneWeights => "zone_weights",
            Self::GameView => "game_view",
            Self::SelectionOutline => "outline",
            Self::AudioRadii => "audio_radii",
            Self::WaterCost => "water_cost",
            Self::AiSight => "ai_sight",
            Self::AiMemory => "ai_memory",
            Self::AiNoises => "ai_noises",
            Self::AiQueries => "ai_queries",
            Self::AiAll => "ai_all",
        }
    }

    /// Kept in the editor settings across restarts
    /// flags. Game View (G) is a moment's look at the game, so it starts off.
    fn remembered(self) -> bool {
        self != Self::GameView
    }

    fn on_by_default(self) -> bool {
        matches!(self, Self::Grid | Self::Gizmos | Self::Icons | Self::Volumes | Self::SelectionOutline)
    }

    /// The Show menu for the settings: `grid` is on, `!grid` is off.
    fn saved(shown: &[ShowItem]) -> Vec<String> {
        let state = |item: ShowItem| if shown.contains(&item) { item.key().to_owned() } else { format!("!{}", item.key()) };
        Self::ALL.into_iter().filter(|item| item.remembered()).map(state).collect()
    }

    /// What the Show menu had on when the editor was last closed. What the
    /// settings do not name (an entry that did not exist yet) has its default.
    fn restored(saved: Option<&[String]>) -> Vec<ShowItem> {
        let named = |key: &str| saved.is_some_and(|keys| keys.iter().any(|saved| saved == key));
        let on = |item: &ShowItem| named(item.key()) || (item.on_by_default() && !named(&format!("!{}", item.key())));
        Self::ALL.into_iter().filter(|item| item.remembered() && on(item)).collect()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Grid => "Grid",
            Self::Gizmos => "Transform Gizmo",
            Self::Icons => "Actor Icons",
            Self::Colliders => "Colliders",
            Self::Navmesh => "Navmesh",
            Self::Skeletons => "Skeletons",
            Self::MotionPaths => "Motion Paths",
            Self::Volumes => "Volumes",
            Self::Zones => "Zones",
            Self::ZoneWeights => "Zone Weights",
            Self::GameView => "Game View",
            Self::SelectionOutline => "Selection Outline",
            Self::AudioRadii => "Sound Attenuation",
            Self::WaterCost => "Water Cost",
            Self::AiSight => "AI Senses",
            Self::AiMemory => "AI Knowledge",
            Self::AiNoises => "AI Noises",
            Self::AiQueries => "AI Queries",
            Self::AiAll => "All AI Agents",
        }
    }

    /// What the entry does, for its tooltip.
    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Grid => "The grid on the ground",
            Self::Gizmos => "The transform gizmo and the handles of the selection",
            Self::Icons => "The icons of lights, cameras, sounds and the other actors without a mesh",
            Self::SelectionOutline => "An outline around the selected meshes, fainter where they are hidden, and a highlight on the mesh under the cursor",
            Self::AudioRadii => "The attenuation radii of every sound emitter; the selected ones always show theirs",
            Self::WaterCost => "Colours every Flow water domain by its cost (green cheap, yellow moderate, red heavy)",
            Self::AiSight => "What the characters see and what hides the others from them: the selected ones, or all with All AI Agents",
            Self::AiMemory => "Where the characters think the others are, how old that is and how they know: seen, heard or told",
            Self::AiNoises => "A circle where something can be heard, as far as it goes",
            Self::AiQueries => "The places the last query weighed, from red to green, and the one it picked",
            Self::AiAll => "Shows the above for every character, not only for the selected ones",
            Self::Colliders => "The collision shapes of physics",
            Self::Navmesh => "Where characters can walk",
            Self::Skeletons => "The bones of animated characters",
            Self::MotionPaths => "Of the characters with motion matching: where they want to go (white) and where the clip that plays takes them (orange)",
            Self::Volumes => "The outlines of what has a size but nothing to see: triggers, fog volumes, reflection probes",
            Self::Zones => "A faint outline of every zone of the level, not only of the selected ones",
            Self::ZoneWeights => "The weight of the zones painted over the ground, one colour per zone",
            Self::GameView => "The scene as the game shows it: no icons, grid, outline or radii",
        }
    }

    /// The icon of the entry in the Show menu.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Grid => "snap-grid",
            Self::Gizmos => "edit-pivot",
            Self::Icons => "light-point",
            Self::SelectionOutline => "show-outline",
            Self::AudioRadii => "show-audio-radii",
            Self::WaterCost => "water-ocean",
            Self::AiSight => "ai-senses",
            Self::AiMemory => "ai-memory",
            Self::AiNoises => "ai-noise",
            Self::AiQueries => "ai-query",
            Self::AiAll => "ai-all",
            Self::Colliders => "physics-cube",
            Self::Navmesh => "player-start",
            Self::Skeletons => "skeleton",
            Self::MotionPaths => "motion-set",
            Self::Volumes => "show-volumes",
            Self::Zones => "zone-sphere",
            Self::ZoneWeights => "zone-region",
            Self::GameView => "game-view",
        }
    }
}

struct GlobalSession(Entity<Session>);

impl Global for GlobalSession {}

/// Reads of the entities that may fail in a row before the log says it.
const QUIET_READS: u32 = 4;

const TICK: Duration = Duration::from_millis(100);
const DETAILS_REFRESH: Duration = Duration::from_millis(400);
/// How often the objects are read again while those of a large world come and go.
const STREAMED_ENTITIES: Duration = Duration::from_millis(700);
const STATS_REFRESH: Duration = Duration::from_millis(1000);

/// The engine protocol used by the game, if it is not that of this editor.
fn other_engine(game_dir: &std::path::Path) -> Option<u32> {
    let engine = oxide_devloop::engine::engine_of(game_dir)?;
    // A copy that no longer exists counts as another version.
    let version = oxide_devloop::engine::protocol_of(&engine).unwrap_or(0);
    (version != PROTOCOL_VERSION).then_some(version)
}

/// A heavy level being loaded can answer late: it is retried,
/// as long as the game is there.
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
                reloads: Arc::default(),
                missed: Default::default(),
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
                log: LogBuffer::on_disk("Editor"),
                entities: Arc::default(),
                large_world: None,
                known_objects: None,
                entities_read: None,
                entities_stale: false,
                entities_reading: false,
                actors: Vec::new(),
                pivot_edit: None,
                compile_toast: None,
                compile_toast_percent: None,
                empty_folders: Default::default(),
                selected: None,
                selected_at: Instant::now(),
                selection: Vec::new(),
                playing: false,
                show_pending: false,
                show_on: false,
                launched_show: None,
                play_players: 1,
                play_network: Default::default(),
                others: Vec::new(),
                hinted: Default::default(),
                ejected: false,
                simulating: false,
                mouse_released: false,
                look_through: None,
                snap: crate::settings::Settings::global(cx).snap,
                snap_steps: crate::settings::Settings::global(cx).snap_steps,
                snap_resent: None,
                view_mode: ViewMode::default(),
                camera_speed: crate::settings::Settings::global(cx).camera_speed,
                selection_style: crate::settings::Settings::global(cx).selection_style.sanitized(),
                camera_speed_save: None,
                view_modes: Vec::new(),
                told_normal_meshes: false,
                stats: None,
                clipboard: None,
                details: None,
                schema: Arc::new(Schema::default()),
                undo: UndoLog::default(),
                paused: true,
                gizmo_mode: GizmoMode::Translate,
                gizmo_space: crate::settings::Settings::global(cx).gizmo_space,
                viewport: ViewportSync::new(),
                build_config: None,
                build_tracy: false,
                stats_overlay: Default::default(),
                show: ShowItem::restored(crate::settings::Settings::global(cx).viewport_show.as_deref()),
                selected_on_screen: None,
                context_click: None,
                menu_asked: None,
                scene_path: None,
                saved_changes: 0,
                runtime_selection_revision: 0,
                play_revision: None,
                last_stats: Instant::now(),
                world_revision: None,
                entities_seen_changes: 0,
                failed_reads: 0,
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

    /// The session, if a project is open.
    pub fn try_global(cx: &App) -> Option<Entity<Session>> {
        cx.try_global::<GlobalSession>().map(|global| global.0.clone())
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

    /// Starts the game attaching it to the main editor window.
    pub fn start(&mut self, main_hwnd: isize, cx: &mut Context<Self>) {
        self.main_hwnd = main_hwnd;
        self.open_level(cx);
    }

    /// The level of a freshly opened project: nothing from before is valid any more.
    pub fn open_level(&mut self, cx: &mut Context<Self>) {
        self.drop_process();
        self.entities = Arc::default();
        self.large_world = None;
        self.known_objects = None;
        self.entities_read = None;
        self.entities_stale = false;
        self.entities_reading = false;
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

    /// "Update Project": the project moves to the engine of this editor.
    pub fn update_project(&mut self, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(matches!(self.state, GameState::Incompatible(_)), "the project already uses this version of OxideEngine");
        let engine = oxide_devloop::template::engine_root().context("the OxideEngine folder is unknown")?;
        ProjectState::global(cx).update(cx, |state, cx| state.update_engine(&engine, cx))?;
        self.log.editor(Level::Info, tr("The project now uses this version of OxideEngine").to_string());
        self.open_level(cx);
        Ok(())
    }

    /// Compiles the project. The open level stays as it is and moves to the new
    /// code only if the compilation succeeds. With `--game` it relaunches the executable.
    pub fn compile(&mut self, cx: &mut Context<Self>) {
        if let Some(executable) = self.game_override.clone() {
            // An executable given from outside (--game): the configuration is not known.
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

    /// Closes the level process. What was visible (entities, selection,
    /// undo) stays: whoever relaunches it puts it back.
    fn drop_process(&mut self) {
        if self.playing {
            self.undo.unpark(&HashMap::new());
            self.selection = std::mem::take(&mut self.level.selection);
            self.selected = None;
        }
        self.stop_others();
        // The old process (if any) dies here: `Drop` terminates it.
        self.game = None;
        self.switching = false;
        self.client = None;
        self.viewport.set_client(None);
        self.generation += 1;
        self.details = None;
        self.playing = false;
        self.ejected = false;
        self.simulating = false;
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

    /// Compiles the game crate in a worker thread; the cargo lines and
    /// the diagnostics arrive in the Output Log.
    /// The configuration to use and where it comes from: `[game] profile` of the
    /// project, otherwise the editor preference.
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
        let launch = oxide_protocol::LaunchArgs { parent_hwnd: Some(self.main_hwnd), ..Default::default() };
        match GameProcess::spawn(&executable, project.as_deref(), &cvars, launch, sender) {
            Ok(game) => {
                self.log.editor(Level::Info, trf("Starting {path} (BRP port {port})", &[("path", &executable.display()), ("port", &game.brp_port)]));
                let client = Arc::new(BrpClient::new(game.brp_port));
                // The viewport can already tell the game where to go: the thread
                // retries until the game answers.
                self.viewport.set_client(Some(client.clone()));
                self.client = Some(client);
                self.output = Some(receiver);
                self.game = Some(game);
                self.state = GameState::Starting;
                self.missed = Default::default();
                self.connect(cx);
            }
            Err(err) => {
                self.state = GameState::Failed(format!("{err:#}"));
                self.log.editor(Level::Error, format!("{err:#}"));
            }
        }
        cx.notify();
    }

    /// Waits for the game to answer, checks the protocol version,
    /// then reads schema and entities.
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
                    // An executable of a previous version: the new one is awaited.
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
                this.refresh_actors(cx);
                // The game restarts in Lit: we put back the chosen mode, if it is still there.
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
                this.snap_resent = None;
                this.send_snap(cx);
                this.send_gizmo_space(cx);
                this.state = GameState::Connected;
                if hello.without_virtual_geometry && !std::mem::replace(&mut this.told_normal_meshes, true) {
                    crate::toasts::Toast::warning(tr("This graphics card cannot draw virtual geometry"))
                        .text(tr("Models are shown as normal meshes: large ones cost more to draw than they do for players with a newer card."))
                        .show(cx);
                }
                for item in [ShowItem::Grid, ShowItem::Colliders, ShowItem::Navmesh] {
                    // The editor's flags travel together; the others start off.
                    let changed = match item {
                        ShowItem::Grid => {
                            let defaults = oxide_protocol::editing::ShowFlags::default();
                            this.show_flags() != defaults
                        }
                        _ => this.shows(item),
                    };
                    if changed {
                        this.send_show(item, cx);
                    }
                }
                this.loading = Loading::Scene;
                this.failures = 0;
                this.log.editor(Level::Info, tr("Connected to the game").to_string());
                let (paths, moved) = std::mem::take(&mut this.missed);
                if !paths.is_empty() || !moved.is_empty() {
                    this.reload_assets(paths, moved, cx);
                }
                // The runtime starts with the simulation paused.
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
        changed |= self.follow_others();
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

    /// Asks the runtime what happened in the viewport (selection, gizmo).
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.poll_in_flight {
            return;
        }
        let Some(client) = self.client.clone() else { return };
        self.poll_in_flight = true;
        let (generation, selection) = (self.generation, self.runtime_selection_revision);
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.poll(selection) }).await;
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
        // A few isolated errors are normal (the game is busy); many in a
        // row mean the link is lost: it is retried.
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
        if poll.viewport_pressed {
            cx.defer(|cx| {
                let windows: Vec<_> = crate::workspace::Workspace::global(cx).read(cx).windows().iter().map(|entry| entry.handle).collect();
                for window in windows {
                    window.update(cx, |_, window, cx| crate::workspace::pointer::pressed_outside(window, cx)).ok();
                }
            });
        }
        if poll.context_click.is_some() {
            self.context_click = poll.context_click;
            changed = true;
        }
        if self.selected_on_screen != poll.selected_on_screen {
            self.selected_on_screen = poll.selected_on_screen;
            changed = true;
        }
        if self.look_through != poll.look_through {
            self.look_through = poll.look_through;
            changed = true;
        }
        for copies in poll.duplicated {
            self.record_drag_duplicate(copies, cx);
        }
        // Play or Stop: the entities from before no longer exist.
        if self.play_revision != Some(poll.play_revision) {
            let first = self.play_revision.is_none();
            self.play_revision = Some(poll.play_revision);
            if !first {
                // On Stop `stop` takes care of it, which knows the recreated ids.
                if poll.playing {
                    self.level_parked();
                    self.forget_world(cx);
                }
                changed = true;
            }
        }
        if poll.selection_revision != self.runtime_selection_revision
            && let Some(selection) = poll.selection
        {
            self.runtime_selection_revision = poll.selection_revision;
            if self.selection != selection {
                self.selection = selection;
                self.selection_changed(cx);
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
        // A drag over several entities is undone in a single step.
        match edits.len() {
            0 => {}
            1 => self.undo.record(edits.into_iter().next().expect("one")),
            _ => self.undo.record(Command::Batch {
                label: tr("Gizmo transform").to_string(),
                commands: edits,
            }),
        }
        // A handle dragged in the viewport (a point of a spline, the radius of a zone).
        for edit in poll.component_edits {
            self.record_component_edit(edit);
            changed = true;
        }
        for edit in poll.terrain_edits {
            self.undo.record(Command::Terrain(edit));
            changed = true;
        }
        // Handles dragged in the viewport (the radii of a sound): one step each.
        let field_edits = !poll.field_edits.is_empty();
        for edit in poll.field_edits {
            let component = edit.component.rsplit("::").next().unwrap_or(&edit.component).to_owned();
            self.undo.record(Command::Write(Edit {
                label: format!("{component} › {}", crate::i18n::tr_dyn(&edit.label)),
                entity: edit.entity,
                component: edit.component,
                path: edit.path,
                before: edit.before,
                after: edit.after,
            }));
        }
        if field_edits {
            self.refresh_details(cx);
            changed = true;
        }
        let known = |world: &Option<oxide_protocol::mosaic::WorldPoll>| world.map(|world| world.revision);
        if self.world_revision != Some(poll.world_revision) || known(&self.large_world) != known(&poll.large_world) {
            self.world_revision = Some(poll.world_revision);
            self.entities_stale = true;
        }
        if self.large_world != poll.large_world {
            self.large_world = poll.large_world;
            changed = true;
        }
        // While the camera goes through a large world its objects come and go all the time.
        let edited = self.entities_seen_changes != self.undo.changes();
        let soon = self.large_world.is_some() && !edited && self.entities_read.is_some_and(|read| read.elapsed() < STREAMED_ENTITIES);
        if self.entities_stale && !soon && !self.entities_reading {
            self.entities_seen_changes = self.undo.changes();
            self.refresh_entities(cx);
        }
        if self.gizmo_mode != poll.gizmo_mode
            || self.paused != poll.paused
            || self.playing != poll.playing
            || self.ejected != poll.ejected
            || self.simulating != poll.simulating
            || self.mouse_released != poll.mouse_released
            || self.view_mode != poll.view_mode
        {
            self.gizmo_mode = poll.gizmo_mode;
            self.paused = poll.paused;
            self.playing = poll.playing;
            self.ejected = poll.ejected;
            self.simulating = poll.simulating;
            self.mouse_released = poll.mouse_released;
            self.play_hint(cx);
            self.view_mode = poll.view_mode;
            changed = true;
        }
        // Only the editor sets the snap: a game that shows another one (it has
        // just restarted, or a change is still on its way) gets it again.
        if poll.snap != self.snap && self.snap_resent != Some(poll.snap) {
            self.snap_resent = Some(poll.snap);
            self.send_snap(cx);
        }
        if changed {
            cx.notify();
        }
    }

    pub fn refresh_entities(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else { return };
        let generation = self.generation;
        self.entities_stale = false;
        self.entities_reading = true;
        let begun = Instant::now();
        self.entities_read = Some(begun);
        let revision = self.large_world.map(|world| world.revision);
        let known = self.known_objects.clone().filter(|(at, _)| Some(*at) == revision);
        let detect = crate::icons::detection_types(self.schema.component_paths());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let live = client.list_entities(&detect)?;
                    let Some(revision) = revision else { return anyhow::Ok((Arc::new(live), None)) };
                    let known = match known {
                        Some((_, known)) => known,
                        None => Arc::new(client.world_objects(&detect)?),
                    };
                    Ok((Arc::new(brp::with_the_rest(live, &known)), Some((revision, known))))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.entities_reading = false;
                // A game that has just loaded a level may be busy for seconds: the next
                // poll asks again, and only a game that keeps not answering is said.
                if result.is_ok() {
                    this.failed_reads = 0;
                } else {
                    this.failed_reads += 1;
                    this.world_revision = None;
                    if this.failed_reads < QUIET_READS {
                        return;
                    }
                }
                if this.loading == Loading::Scene {
                    this.loading = Loading::Done;
                    cx.notify();
                }
                match result {
                    Ok((entities, known)) => {
                        // The old list is long to free: not here.
                        let old = std::mem::replace(&mut this.entities, entities);
                        let known = std::mem::replace(&mut this.known_objects, known);
                        cx.background_executor().spawn(async move { drop((old, known)) }).detach();
                        // The list of a large world takes a while: what was created and selected
                        // meanwhile is not in it.
                        if let Some(selected) = this.selected
                            && this.selected_at < begun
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
                // The selection may have changed while the request was in flight.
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


    /// Runs a BRP call in the background and, if it succeeds, `then` on the UI thread.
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
                        // The others are visible by themselves: the command had no effect.
                        if matches!(what, "Saving the scene" | "Loading the scene" | "New Scene" | "New scene" | "Save Effect" | "Place Asset" | "Assign Material" | "Change Mesh" | "Convert to Objects" | "Play" | "Add Terrain" | "Import Heightmap") {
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

    /// Edit of a field from the inspector: writes it to the game and, if it succeeds,
    /// records it for undo.
    pub fn edit_field(&mut self, edit: Edit, cx: &mut Context<Self>) {
        let (entity, component, path, value) = (edit.entity, edit.component.clone(), edit.path.clone(), edit.after.clone());
        // The Outliner shows the Tarsia script next to the name: it is reread.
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

    /// Writes a value without recording it for undo: used while
    /// dragging a numeric field (on release [`Self::edit_field`] records
    /// a single change).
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

    /// Saves the scene; `then` only if it succeeded.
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

    /// The first level saved in the Content becomes the one the
    /// game starts with outside the editor: without it, the distributed game opens none.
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

    /// The current scene is the one on disk (after a save or a load).
    pub fn mark_saved(&mut self) {
        self.saved_changes = self.undo.changes();
    }

    /// The open level file was deleted: the scene stays open,
    /// without a file and to be saved (title and status bar no longer name it).
    pub fn scene_file_deleted(&mut self, cx: &mut Context<Self>) {
        self.scene_is_new();
        self.saved_changes = self.undo.changes().wrapping_add(1);
        self.log.editor(Level::Warn, tr("The open level was deleted: save it again to keep it").to_string());
        cx.notify();
    }

    /// There are scene changes not yet saved.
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
                // The entities from before no longer exist.
                this.forget_world(cx);
                cx.notify();
            },
        );
    }

    /// An empty scene, with a sky, its sun and a camera; with `large_world`, one whose objects come
    /// and go around who looks.
    pub fn new_scene(&mut self, large_world: bool, cx: &mut Context<Self>) {
        self.run_brp("New Scene", cx, move |client| client.new_scene(large_world), |this, _, cx| this.scene_was_renewed(cx));
    }

    /// The game has a new scene, which has no file yet.
    pub fn scene_was_renewed(&mut self, cx: &mut Context<Self>) {
        self.log.editor(Level::Info, tr("New scene").to_string());
        self.scene_is_new();
        self.empty_folders.clear();
        self.saved_changes = self.undo.changes();
        self.scene_touched();
        self.set_selection(Vec::new(), cx);
        self.forget_world(cx);
        cx.notify();
    }

    /// The editor camera frames the selection. While playing the view belongs to the game.
    pub fn frame_selection(&mut self, cx: &mut Context<Self>) {
        if !self.playing && !self.selection.is_empty() {
            self.run_brp("Frame Selected", cx, |client| client.frame_selection(), |_, _, _| {});
        }
    }

    pub fn clear_log(&mut self, cx: &mut Context<Self>) {
        self.log.clear();
        cx.notify();
    }

    /// The BRP client of the current game, if the process has started.
    /// Grows with every game restart: whoever keeps game data discards it.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// An editor line in the Output Log.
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

/// In the build thread: `cargo build` of the crate in `dir`.
fn build_game(
    dir: &std::path::Path,
    config: oxide_project::BuildConfiguration,
    tracy: bool,
    running: Option<std::time::SystemTime>,
    sender: &mpsc::Sender<BuildMessage>,
) -> std::result::Result<Option<Built>, BuildError> {
    run_build(dir, config, tracy, running, sender).unwrap_or_else(|err| {
        let build_dir = err.downcast_ref::<oxide_devloop::cargo::UnreachableBuildDir>().is_some();
        Err(BuildError { errors: 0, text: format!("{err:#}"), build_dir })
    })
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
    // A project created before the `development` profile does not have it in its
    // Cargo.toml: it is compiled in Debug and that is said.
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
    // Tracy: the runtime feature, which the game has among its direct dependencies.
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
        let text = match (errors, outcome.cargo_error) {
            (0, Some(error)) => error,
            (0, None) => "cargo stopped without saying why".to_owned(),
            (1, _) => "1 error".to_owned(),
            _ => format!("{errors} errors"),
        };
        return Ok(Err(BuildError { errors, text, build_dir: false }));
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

/// Game build, hot reload and project assets.
impl Session {
    /// Lines of the build in progress; when the build ends it launches the game (or waits for the import).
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

    /// What is happening, told to whoever uses the editor.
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

    /// Hot reload: the game rereads the manifest and reloads the changed assets.
    /// `moved`: the assets with a new path, as (from, to). The open level, its
    /// history and its copy name the new ones, so it needs no save or reload.
    pub fn reload_assets(&mut self, paths: Vec<String>, moved: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.undo.follow_moves(&moved);
        self.copy_follows_moves(&moved);
        if !self.state.is_connected() {
            if matches!(self.state, GameState::Starting) {
                self.missed.0.extend(paths);
                self.missed.1.extend(moved);
            }
            return;
        }
        let count = paths.len();
        let actors: Vec<String> = paths.iter().filter(|path| oxide_protocol::actors::is_actor_file(path)).cloned().collect();
        let reload = self.reloads.clone();
        self.run_brp(
            "Hot reload",
            cx,
            move |client| {
                // Let go when the call ends, well or badly.
                let _reload = reload;
                client.reload_assets(&paths, &moved)
            },
            move |this, reloaded, cx| {
                this.refresh_actors(cx);
                if !actors.is_empty() {
                    // Outside this update: the windows read the session.
                    cx.defer(move |cx| crate::actor_window::reloaded(&actors, cx));
                }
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

    /// The game is about to read what the last import changed: until then it
    /// still has the old files, or none for a new asset.
    pub fn is_reloading(&self) -> bool {
        Arc::strong_count(&self.reloads) > 1
    }

    /// Puts a project asset in the scene (dragged from the Content
    /// Browser), with undo. `viewport` is the drop point from 0 to 1.
    pub fn spawn_asset(&mut self, path: String, place: Option<Spot>, position: Option<[f32; 3]>, cx: &mut Context<Self>) {
        if self.playing {
            self.log.editor(Level::Warn, tr("Stop Play In Editor before placing assets").to_string());
            cx.notify();
            return;
        }
        let label = trf("Place {name}", &[("name", &crate::project::file_name(&path))]);
        let (viewport, ground) = Spot::split(place);
        let request = oxide_protocol::editing::SpawnAsset { path, viewport, position, ground, name: None, parent: None };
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
                    group,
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

/// Editing operations: multiple selection, Play-In-Editor, entities and
/// components, with their undo.
impl Session {
    /// Selects a single entity (or none).
    pub fn select(&mut self, entity: Option<u64>, cx: &mut Context<Self>) {
        self.set_selection(entity.into_iter().collect(), cx);
    }

    /// The selection decided in the editor; the last is the main one. The runtime
    /// receives it to draw the gizmo.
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
        self.selection_changed(cx);
        self.run_brp("Selection", cx, move |client| client.select_many(&unique), |_, _, _| {});
        cx.notify();
    }

    /// The last of the selection is the main one.
    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        let primary = self.selection.last().copied();
        if self.selected != primary {
            self.selected = primary;
            self.selected_at = Instant::now();
            self.details = None;
            self.refresh_details(cx);
        }
    }


    // ---- Play-In-Editor ---------------------------------------------------

    pub fn play(&mut self, cx: &mut Context<Self>) {
        self.play_with(false, None, cx);
    }

    /// Plays from a point of the level, X and Y in metres, and not from its Player Starts.
    pub fn play_from(&mut self, at: [f32; 2], cx: &mut Context<Self>) {
        self.play_with(false, Some(at), cx);
    }

    /// Runs the level without a player, seen from the editor's camera.
    pub fn simulate(&mut self, cx: &mut Context<Self>) {
        self.play_with(true, None, cx);
    }

    fn play_with(&mut self, simulate: bool, at: Option<[f32; 2]>, cx: &mut Context<Self>) {
        if self.playing {
            return;
        }
        // If the level closes while playing, it returns as it is now.
        self.copy_scene(cx, move |this, _, cx| this.start_play(simulate, at, cx));
    }

    fn start_play(&mut self, simulate: bool, at: Option<[f32; 2]>, cx: &mut Context<Self>) {
        let players = if simulate { 1 } else { self.play_players() };
        let request = oxide_protocol::editing::PlayStart { simulate, players, at };
        self.run_brp("Play", cx, move |client| client.play_start(&request), move |this, started, cx| {
            if let Some(address) = started.join {
                this.start_others(address, cx);
            }
            this.level_parked();
            this.playing = true;
            (this.ejected, this.simulating) = (simulate, simulate);
            this.paused = false;
            if std::mem::take(&mut this.show_pending) {
                this.send_show_mode(true, cx);
            }
            this.play_hint(cx);
            // Playing in the viewport: if another document is in front, it switches to the level.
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
        self.stop_others();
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

    /// F8: detaches from the game camera, or returns to it. Only in Play.
    pub fn toggle_eject(&mut self, cx: &mut Context<Self>) {
        let view = oxide_protocol::editing::PlayView { ejected: Some(!self.ejected), mouse_released: None };
        self.set_play_view(view, cx);
    }

    /// Shift+F1: the mouse returns to the editor, the game keeps running.
    pub fn release_mouse(&mut self, cx: &mut Context<Self>) {
        self.set_play_view(oxide_protocol::editing::PlayView { ejected: None, mouse_released: Some(true) }, cx);
    }

    fn set_play_view(&mut self, view: oxide_protocol::editing::PlayView, cx: &mut Context<Self>) {
        if !self.playing {
            return;
        }
        // The new state arrives with the next poll.
        let wants_back = view.ejected == Some(false);
        self.run_brp("Play", cx, move |client| client.play_view(view), move |this, view, cx| {
            if wants_back && view.ejected == Some(true) {
                this.viewport_hint(tr("The level has no camera to go back to").to_string(), cx);
            }
        });
    }

    /// Says in the viewport what is controlled and how to go back.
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
            (_, true, _) if self.simulating => trf("Simulating without a player  |  {key} to play", &[("key", &key("play.eject"))]),
            (_, true, _) => trf("Free camera  |  {key} to return to the player", &[("key", &key("play.eject"))]),
            (_, _, true) => tr("Mouse released  |  click to play").to_string(),
            _ => trf("{mouse} to free the mouse  |  {eject} for a free camera", &[("mouse", &key("play.release_mouse")), ("eject", &key("play.eject"))]),
        };
        self.viewport_hint(text, cx);
    }

    fn viewport_hint(&mut self, text: String, cx: &mut Context<Self>) {
        self.run_brp("Play", cx, move |client| client.call(oxide_protocol::editing::methods::VIEW_HINT, Some(serde_json::json!({ "text": text }))).map(|_| ()), |_, _, _| {});
    }

    /// The entities from before no longer exist (Play, Stop, scene loaded).
    fn forget_world(&mut self, cx: &mut Context<Self>) {
        self.undo.clear();
        self.selection.clear();
        self.selected = None;
        self.details = None;
        self.refresh_entities(cx);
    }

    // ---- Entities -----------------------------------------------------------

    /// `place`: where it goes, or in front of the camera.
    pub fn create_entity(&mut self, kind: EntityKind, parent: Option<u64>, place: Option<Spot>, cx: &mut Context<Self>) {
        let (viewport, ground) = Spot::split(place);
        let label = trf("Add {kind}", &[("kind", &tr(kind.label()))]);
        self.run_brp(
            "Add",
            cx,
            move |client| {
                let created = client.create_entities(kind, parent, None, viewport, ground)?;
                let group = client.serialize_entities(&created)?;
                Ok((created, group))
            },
            move |this, (created, group), cx| {
                let Some(&id) = created.first() else { return };
                this.undo.record(Command::Spawned {
                    label,
                    group,
                    created,
                });
                this.refresh_entities(cx);
                this.set_selection(vec![id], cx);
                // A terrain is created to be sculpted.
                if kind == EntityKind::Terrain {
                    crate::workspace::Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(crate::panels::PanelKind::Landscape, cx));
                }
            },
        );
    }

    /// Another mesh for these objects, in one undo step.
    pub fn change_mesh(&mut self, entities: Vec<u64>, to: MeshTarget, cx: &mut Context<Self>) {
        let request = ChangeMesh { entities, to };
        self.run_brp("Change Mesh", cx, move |client| client.change_mesh(&request), |this, changed, cx| this.mesh_changed(changed, cx));
    }

    pub fn mesh_changed(&mut self, changed: ChangedMeshes, cx: &mut Context<Self>) {
        if let Some(step) = crate::change_mesh::undo_step(changed) {
            self.undo.record(step);
            self.refresh_details(cx);
            self.refresh_entities(cx);
        }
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
                let spawned = client.spawn_entities(&SpawnEntities::from(&group))?;
                Ok((group, spawned))
            },
            |this, (group, spawned), cx| {
                let created: Vec<u64> = spawned.roots.iter().map(|(_, new)| *new).collect();
                this.undo.record(Command::Spawned {
                    label: tr("Duplicate").to_string(),
                    group,
                    created: created.clone(),
                });
                this.refresh_entities(cx);
                this.set_selection(created, cx);
            },
        );
    }

    /// In the place of an object with a graph, an object for each model that the graph puts in its area.
    pub fn convert_procedural(&mut self, entity: u64, cx: &mut Context<Self>) {
        self.run_brp(
            "Convert to Objects",
            cx,
            move |client| client.call_as::<oxide_protocol::actors::Replaced>(oxide_protocol::procedural::methods::CONVERT, oxide_protocol::editing::EntityId { entity }),
            |this, done, cx| {
                let count = crate::panels::large_world::grouped(done.after.roots.len());
                this.set_selection(Vec::new(), cx);
                this.actor_replaced(tr("Convert to Objects").to_string(), done, cx);
                Toast::success(trf("{count} objects in the level", &[("count", &count)])).show(cx);
            },
        );
    }

    /// Copies made in the viewport by dragging the gizmo with Alt: one undo
    /// step, which removes them (redo puts them back where they were dropped).
    fn record_drag_duplicate(&mut self, copies: Vec<u64>, cx: &mut Context<Self>) {
        if copies.is_empty() {
            return;
        }
        self.run_brp(
            "Duplicate",
            cx,
            move |client| Ok((client.serialize_entities(&copies)?, copies)),
            |this, (group, copies), cx| {
                this.undo.record(Command::Spawned {
                    label: tr("Duplicate").to_string(),
                    group,
                    created: copies,
                });
                this.refresh_entities(cx);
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
                    group,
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

    /// Pastes the copied entities under the same parent as the originals
    /// (if it still exists), at the same position.
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(group) = self.clipboard.clone() else {
            return;
        };
        self.run_brp(
            "Paste",
            cx,
            move |client| {
                let spawned = client.spawn_entities(&SpawnEntities::from(&group))?;
                Ok((group, spawned))
            },
            |this, (group, spawned), cx| {
                let created: Vec<u64> = spawned.roots.iter().map(|(_, new)| *new).collect();
                this.undo.record(Command::Spawned {
                    label: tr("Paste").to_string(),
                    group,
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

    /// Changes parent (or makes roots with `None`) keeping the world position.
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
            Some(group) => self.undo.record(Command::Spawned { label, group, created: vec![result.entity] }),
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
        // The value for undo is read from the game, right before removing it:
        // it does not depend on what the Details panel shows.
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
        self.remember_snap_steps();
        let steps = self.snap_steps;
        crate::settings::update(cx, |settings| {
            settings.snap = snap;
            settings.snap_steps = steps;
        });
        self.snap_resent = None;
        self.send_snap(cx);
        cx.notify();
    }

    /// Along the axes of the world, or of the object: kept across restarts.
    pub fn set_gizmo_space(&mut self, space: GizmoSpace, cx: &mut Context<Self>) {
        self.gizmo_space = space;
        crate::settings::update(cx, |settings| settings.gizmo_space = space);
        self.send_gizmo_space(cx);
        cx.notify();
    }

    pub fn toggle_gizmo_space(&mut self, cx: &mut Context<Self>) {
        let other = if self.gizmo_space == GizmoSpace::World { GizmoSpace::Local } else { GizmoSpace::World };
        self.set_gizmo_space(other, cx);
    }

    fn send_gizmo_space(&mut self, cx: &mut Context<Self>) {
        let space = self.gizmo_space;
        self.run_brp("Gizmo", cx, move |client| client.set_gizmo_space(space), |_, _, _| {});
    }

    /// The step of a snap: the one in use, or the one it had before it was turned off.
    pub fn snap_step(&self, kind: SnapKind) -> f32 {
        kind.get(&self.snap).unwrap_or(self.snap_steps[kind as usize])
    }

    /// Turns a snap on (with its last step) or off.
    pub fn toggle_snap(&mut self, kind: SnapKind, cx: &mut Context<Self>) {
        let mut snap = self.snap;
        let value = if kind.get(&snap).is_some() { None } else { Some(self.snap_step(kind)) };
        kind.set(&mut snap, value);
        self.set_snap(snap, cx);
    }

    /// Picks the step of a snap from its menu, and turns it on.
    pub fn set_snap_step(&mut self, kind: SnapKind, step: f32, cx: &mut Context<Self>) {
        let mut snap = self.snap;
        kind.set(&mut snap, Some(step));
        self.set_snap(snap, cx);
    }

    fn send_snap(&mut self, cx: &mut Context<Self>) {
        let snap = self.snap;
        self.run_brp("Snap", cx, move |client| client.set_snap(snap), |_, _, _| {});
    }

    fn remember_snap_steps(&mut self) {
        for kind in SnapKind::ALL {
            if let Some(step) = kind.get(&self.snap).filter(|step| *step > 0.0) {
                self.snap_steps[kind as usize] = step;
            }
        }
    }

    pub fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        self.view_mode = mode;
        self.run_brp("View Mode", cx, move |client| client.set_view_mode(mode), |_, _, _| {});
        cx.notify();
    }

    /// How the viewport is drawn. It is a preference: the scene does not change.
    pub fn set_view_quality(&mut self, quality: ViewQuality, cx: &mut Context<Self>) {
        crate::settings::update(cx, |settings| settings.view_quality = quality);
        self.send_view_quality(cx);
        cx.notify();
    }

    fn send_view_quality(&mut self, cx: &mut Context<Self>) {
        let quality = crate::settings::Settings::global(cx).view_quality;
        self.run_brp("Viewport Quality", cx, move |client| client.set_view_quality(quality), |_, _, _| {});
    }

    /// The speed chosen in the viewport bar or via remote control.
    pub fn set_camera_speed(&mut self, speed: f32, cx: &mut Context<Self>) {
        self.remember_camera_speed(speed, cx);
        self.send_camera_speed(cx);
    }

    fn send_camera_speed(&mut self, cx: &mut Context<Self>) {
        let speed = self.camera_speed;
        self.run_brp("Camera Speed", cx, move |client| client.set_camera_speed(speed), |_, _, _| {});
    }

    /// It stays for the next session. With the wheel and the slider it changes
    /// continuously: it is written to the preferences when it stops.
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

    /// Shows or hides a visual aid of the viewport (Show menu).
    pub fn set_show(&mut self, item: ShowItem, visible: bool, cx: &mut Context<Self>) {
        self.show.retain(|shown| *shown != item);
        if visible {
            self.show.push(item);
        }
        if item.remembered() {
            let keys = ShowItem::saved(&self.show);
            crate::settings::update(cx, |settings| settings.viewport_show = Some(keys));
        }
        self.send_show(item, cx);
        cx.notify();
    }

    fn send_show(&mut self, item: ShowItem, cx: &mut Context<Self>) {
        let visible = self.shows(item);
        let (method, params) = match item {
            ShowItem::Colliders => (oxide_protocol::methods::PHYSICS_DEBUG_DRAW, serde_json::json!({ "enabled": visible })),
            ShowItem::Navmesh => (oxide_protocol::gameplay::methods::NAV_DEBUG_DRAW, serde_json::json!({ "enabled": visible })),
            _ => (oxide_protocol::editing::methods::VIEW_SET_SHOW, serde_json::to_value(self.show_flags()).unwrap_or_default()),
        };
        self.run_brp("Show", cx, move |client| client.call(method, Some(params)).map(|_| ()), |_, _, _| {});
    }

    /// What the game draws over the scene for the editor.
    fn show_flags(&self) -> oxide_protocol::editing::ShowFlags {
        oxide_protocol::editing::ShowFlags {
            grid: self.shows(ShowItem::Grid),
            gizmos: self.shows(ShowItem::Gizmos),
            skeletons: self.shows(ShowItem::Skeletons),
            motion_paths: self.shows(ShowItem::MotionPaths),
            icons: self.shows(ShowItem::Icons),
            game_view: self.shows(ShowItem::GameView),
            volumes: self.shows(ShowItem::Volumes),
            zones: self.shows(ShowItem::Zones),
            zone_weights: self.shows(ShowItem::ZoneWeights),
            outline: self.shows(ShowItem::SelectionOutline),
            audio_radii: self.shows(ShowItem::AudioRadii),
            water_cost: self.shows(ShowItem::WaterCost),
            ai_sight: self.shows(ShowItem::AiSight),
            ai_memory: self.shows(ShowItem::AiMemory),
            ai_noises: self.shows(ShowItem::AiNoises),
            ai_queries: self.shows(ShowItem::AiQueries),
            ai_all: self.shows(ShowItem::AiAll),
            selection: self.selection_style,
        }
    }

    /// The colour and width of the selection outline (editor preferences).
    pub fn set_selection_style(&mut self, style: oxide_protocol::editing::SelectionStyle, cx: &mut Context<Self>) {
        let style = style.sanitized();
        if style == self.selection_style {
            return;
        }
        self.selection_style = style;
        crate::settings::update(cx, |settings| settings.selection_style = style);
        self.send_show(ShowItem::Grid, cx);
        cx.notify();
    }

    /// G: Game View on or off.
    pub fn toggle_game_view(&mut self, cx: &mut Context<Self>) {
        let on = self.shows(ShowItem::GameView);
        self.set_show(ShowItem::GameView, !on, cx);
    }

    /// The selected entity, when it is a camera.
    pub fn selected_camera(&self) -> Option<u64> {
        let row = self.entities.iter().find(|row| Some(row.id) == self.selected)?;
        let camera = |kind: &crate::icons::EntityIcon| matches!(kind, crate::icons::EntityIcon::Camera | crate::icons::EntityIcon::CameraRail);
        row.kinds.iter().any(camera).then_some(row.id)
    }

    /// Shows in the viewport what a camera of the level sees, or goes back to
    /// the editor's own view (`None`).
    pub fn set_look_through(&mut self, camera: Option<u64>, cx: &mut Context<Self>) {
        self.look_through = camera;
        let name = camera.and_then(|id| self.entities.iter().find(|row| row.id == id)).and_then(|row| row.name.clone());
        let request = oxide_protocol::editing::LookThrough { entity: camera };
        self.run_brp(
            "Look Through",
            cx,
            move |client| client.call(oxide_protocol::editing::methods::VIEW_LOOK_THROUGH, Some(serde_json::to_value(request)?)).map(|_| ()),
            |_, (), _| {},
        );
        let hint = match camera {
            Some(_) => {
                let key = crate::actions::find("viewport.look_through")
                    .and_then(|command| crate::actions::keystroke_for(command, cx))
                    .map_or_else(|| "—".to_owned(), |key| crate::workspace::display_keystroke(&key).to_string());
                trf("Through {camera}  |  {key} to go back", &[("camera", &name.unwrap_or_else(|| tr("Camera").to_string())), ("key", &key)])
            }
            None => String::new(),
        };
        self.viewport_hint(hint, cx);
        cx.notify();
    }

    /// Ctrl+Shift+P: through the selected camera, or back.
    pub fn toggle_look_through(&mut self, cx: &mut Context<Self>) {
        if self.playing {
            return;
        }
        match (self.look_through, self.selected_camera()) {
            (Some(_), _) => self.set_look_through(None, cx),
            (None, Some(camera)) => self.set_look_through(Some(camera), cx),
            (None, None) => self.viewport_hint(tr("Select a camera to look through it").to_string(), cx),
        }
    }

    /// The shortcuts pressed with the viewport in focus. The window loses the
    /// internal focus (a text field, a graph): the command is for the scene.
    fn run_viewport_keystrokes(&self, keystrokes: Vec<String>, playing: bool, cx: &mut Context<Self>) {
        for text in keystrokes {
            let Some(command) = crate::actions::for_viewport_keystroke(&text, playing, cx) else { continue };
            cx.defer(move |cx| {
                if let Some(window) = cx.active_window() {
                    window.update(cx, |_, window, cx| crate::workspace::pointer::let_go(window, cx)).ok();
                }
                crate::actions::run(command.id, cx);
            });
        }
    }

    /// Shows or hides the statistics overlay in the viewport.
    pub fn set_stats_overlay(&mut self, mode: oxide_protocol::profiler::OverlayMode, cx: &mut Context<Self>) {
        self.stats_overlay = mode;
        let request = stats_request(mode, cx);
        self.run_brp(
            "Stats Overlay",
            cx,
            move |client| client.call(oxide_protocol::profiler::methods::OVERLAY, Some(serde_json::json!(request))).map(|_| ()),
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
                    // The timeout of the calls follows the game speed.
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

    /// A new terrain in the level.
    pub fn create_terrain(&mut self, request: terrain::CreateTerrain, cx: &mut Context<Self>) {
        self.run_brp(
            "Add Terrain",
            cx,
            move |client| client.create_terrain(&request),
            |this, (id, group), cx| {
                this.undo.record(Command::Spawned { label: tr("Add Terrain").to_string(), group, created: vec![id] });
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

    /// A change of a component already made by the game (a handle in the
    /// viewport, `spline.edit`) enters the history.
    pub fn record_component_edit(&mut self, edit: oxide_protocol::ComponentEdit) {
        self.undo.record(Command::Write(Edit {
            label: edit.label,
            entity: edit.entity,
            component: edit.component,
            path: String::new(),
            before: edit.before,
            after: edit.after,
        }));
    }

    /// Changes the game made together enter the history as one step.
    pub fn record_component_edits(&mut self, mut edits: Vec<oxide_protocol::ComponentEdit>, cx: &mut Context<Self>) {
        match edits.len() {
            0 => return,
            1 => edits.drain(..).for_each(|edit| self.record_component_edit(edit)),
            _ => {
                let label = edits[0].label.clone();
                let write = |edit: oxide_protocol::ComponentEdit| {
                    Command::Write(Edit { label: edit.label, entity: edit.entity, component: edit.component, path: String::new(), before: edit.before, after: edit.after })
                };
                self.undo.record(Command::Batch { label, commands: edits.into_iter().map(write).collect() });
            }
        }
        self.refresh_details(cx);
        cx.notify();
    }

    /// A terrain change already made by the game enters the history.
    pub fn record_terrain(&mut self, edit: terrain::TerrainEdit, cx: &mut Context<Self>) {
        self.undo.record(Command::Terrain(edit));
        cx.notify();
    }

    // ---- Annulla / ripeti ---------------------------------------------------

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.step_history(true, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.step_history(false, cx);
    }

    /// One step back in the history, or ahead. What it undoes or does again, and where it says
    /// that it is over, or why it failed; `None` when there is nothing, or another step is going on.
    pub fn step_history(&mut self, undo: bool, cx: &mut Context<Self>) -> Option<(String, Receiver<Result<(), String>>)> {
        let command = if undo { self.undo.begin_undo() } else { self.undo.begin_redo() }?;
        let label = command.label();
        let (told, outcome) = mpsc::sync_channel(1);
        self.run_history(command, undo, told, cx);
        Some((label, outcome))
    }

    fn run_history(&mut self, command: Command, undo: bool, told: SyncSender<Result<(), String>>, cx: &mut Context<Self>) {
        let label = command.label();
        let message = if undo {
            trf("Undo: {label}", &[("label", &label)])
        } else {
            trf("Redo: {label}", &[("label", &label)])
        };
        self.log.editor(Level::Info, message);
        let Some(client) = self.client.clone() else {
            self.undo.abort(command, undo);
            let _ = told.send(Err("the game is not running".into()));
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
                let _ = told.send(outcome.as_ref().map(|_| ()).map_err(|error| format!("{error:#}")));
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
                        // The terrain was reloaded: its previous history is no longer
                        // there, and keeping it would stall that of everything else.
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

/// Runs (in the background) the undo or redo of a command, updating it
/// with the new ids of the recreated entities and collecting the
/// old → new mapping in `remap`.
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
                *group = removed;
                created.clear();
            } else {
                let spawned = client.spawn_entities(&SpawnEntities::from(&*group))?;
                *created = spawned.roots.iter().map(|(_, new)| *new).collect();
                remap.extend(spawned.all);
            }
            Ok(())
        }
        Command::Despawned { group, alive, .. } => {
            if undo {
                let spawned = client.spawn_entities(&SpawnEntities::from(&*group))?;
                *alive = spawned.roots.iter().map(|(_, new)| *new).collect();
                remap.extend(spawned.all);
            } else {
                let removed = client.despawn_entities(alive)?;
                *group = removed;
                alive.clear();
            }
            Ok(())
        }
        Command::Terrain(edit) => {
            let position = if undo { edit.before } else { edit.after };
            let seek = terrain::SeekTerrain { asset: edit.asset.clone(), epoch: edit.epoch, position };
            client.call(terrain::methods::SEEK, Some(serde_json::to_value(seek)?)).map(|_| ())
        }
        Command::ActorFile { content, path, before, after, .. } => {
            let text = if undo { before } else { after };
            std::fs::write(content.join(&*path), &*text)?;
            let params = oxide_protocol::actors::ActorText { path: path.clone(), text: text.clone() };
            client.call(oxide_protocol::actors::methods::TEXT, Some(serde_json::to_value(params)?)).map(|_| ())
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

/// Graph materials: assignment to a mesh, with undo.
impl Session {
    /// Puts the material (`.oxmat` or `.oxmatinst`) on the entity. If it already has a
    /// `GraphMaterial` only the path changes (the per-entity parameters stay).
    pub fn assign_material(&mut self, entity: u64, material: String, cx: &mut Context<Self>) {
        // A model placed in the level has no mesh of its own: its slots take it.
        if self.details.as_ref().is_some_and(|details| details.entity == entity && details.components.material_slots.as_ref().is_some_and(|slots| !slots.is_empty())) {
            return self.assign_slot_material(entity, None, material, cx);
        }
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

    /// Puts the material on the entity under the viewport point (from 0 to 1):
    /// an asset dragged from the Content Browser.
    /// Puts a material in a slot of a model placed in the level, with undo (an
    /// empty `material`: the glTF's own material again). The choice is saved
    /// on the model, since the meshes of a glTF are not saved.
    pub fn assign_slot_material(&mut self, entity: u64, slot: impl Into<Option<String>>, material: String, cx: &mut Context<Self>) {
        let component = oxide_protocol::material::MODEL_MATERIALS;
        let slot: Option<String> = slot.into();
        let name = if material.is_empty() { slot.clone().unwrap_or_default() } else { crate::project::file_name(&material).to_owned() };
        self.run_brp(
            "Assign Material",
            cx,
            move |client| {
                let before = client.entity_components(entity)?.values.into_iter().find(|(name, _)| name == component).map(|(_, value)| value);
                // No slot: every slot of the model (Apply to Selection on the model).
                let slots = match slot {
                    Some(slot) => vec![slot],
                    None => client.material_slots(entity, None)?.slots.into_iter().map(|slot| slot.name).collect(),
                };
                let mut after = before.as_ref().and_then(|value| value.get("slots")).cloned().unwrap_or_else(|| json!([]));
                for slot in &slots {
                    after = slots_with(Some(&json!({ "slots": after })), slot, &material);
                }
                match &before {
                    Some(_) => client.write_field(entity, component, ".slots", after.clone())?,
                    None => client.insert_component(entity, component, json!({ "slots": after }))?,
                }
                Ok((before, after))
            },
            move |this, (before, after), cx| {
                let command = match before {
                    Some(before) => Command::Write(Edit {
                        label: trf("Assign {name}", &[("name", &name)]),
                        entity,
                        component: component.to_owned(),
                        path: ".slots".to_owned(),
                        before: before.get("slots").cloned().unwrap_or_else(|| json!([])),
                        after,
                    }),
                    None => Command::AddComponent { entity, component: component.to_owned(), value: json!({ "slots": after }) },
                };
                this.undo.record(command);
                this.log.editor(Level::Info, trf("Assigned {name} to {entity}", &[("name", &name), ("entity", &this.display_name(entity))]));
                this.refresh_details(cx);
            },
        );
    }

    pub fn assign_material_at(&mut self, material: String, viewport: [f32; 2], cx: &mut Context<Self>) {
        self.run_brp(
            "Assign Material",
            cx,
            move |client| {
                let hit = client.pick(viewport[0], viewport[1])?;
                // A mesh of a model placed in the level: its slot, on the model.
                let slot = match (hit.entity, hit.part) {
                    (Some(entity), Some(part)) => client.material_slots(entity, Some(part))?.part_slot,
                    _ => None,
                };
                Ok((hit.entity, slot, material))
            },
            |this, (entity, slot, material), cx| match entity {
                Some(entity) if let Some(slot) = slot => this.assign_slot_material(entity, slot, material, cx),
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

/// The slots of `ModelMaterials` (`before`) with `slot` set to `material`
/// (removed when it is empty), sorted by slot.
fn slots_with(before: Option<&Value>, slot: &str, material: &str) -> Value {
    let mut slots: Vec<Value> = before.and_then(|value| value.get("slots")).and_then(Value::as_array).cloned().unwrap_or_default();
    slots.retain(|entry| entry.get("slot").and_then(Value::as_str) != Some(slot));
    if !material.is_empty() {
        slots.push(json!({ "slot": slot, "material": material }));
    }
    slots.sort_by(|a, b| a.get("slot").and_then(Value::as_str).cmp(&b.get("slot").and_then(Value::as_str)));
    Value::Array(slots)
}

#[cfg(test)]
mod slot_tests {
    use super::*;

    #[test]
    fn a_slot_is_set_replaced_and_cleared() {
        let one = slots_with(None, "Bark", "materials/bark.oxmat");
        assert_eq!(one, json!([{ "slot": "Bark", "material": "materials/bark.oxmat" }]));
        let two = slots_with(Some(&json!({ "slots": one })), "Leaf", "materials/leaf.oxmat");
        let replaced = slots_with(Some(&json!({ "slots": two })), "Bark", "materials/oak.oxmat");
        assert_eq!(replaced, json!([{ "slot": "Bark", "material": "materials/oak.oxmat" }, { "slot": "Leaf", "material": "materials/leaf.oxmat" }]));
        assert_eq!(slots_with(Some(&json!({ "slots": replaced })), "Bark", ""), json!([{ "slot": "Leaf", "material": "materials/leaf.oxmat" }]));
    }
}

/// What the game needs to draw the statistics overlay: the mode and the
/// corners chosen in the Editor Preferences.
pub fn stats_request(mode: oxide_protocol::profiler::OverlayMode, cx: &App) -> oxide_protocol::profiler::SetOverlay {
    let settings = crate::settings::Settings::global(cx);
    oxide_protocol::profiler::SetOverlay { mode, corner: settings.stats_corner, graph_corner: settings.stats_graph_corner }
}

/// Sends the corners to the game again after they change, if the overlay is shown.
pub fn refresh_stats_overlay(cx: &mut App) {
    let Some(session) = Session::try_global(cx) else { return };
    let mode = session.read(cx).stats_overlay;
    if mode != oxide_protocol::profiler::OverlayMode::Off {
        session.update(cx, |session, cx| session.set_stats_overlay(mode, cx));
    }
}

#[cfg(test)]
mod show_tests {
    use super::ShowItem;

    #[test]
    fn every_show_item_has_its_own_key() {
        for item in ShowItem::ALL {
            assert_eq!(ShowItem::ALL.into_iter().filter(|other| other.key() == item.key()).count(), 1, "{}", item.key());
        }
    }

    #[test]
    fn the_show_menu_comes_back_as_it_was_left() {
        assert!(ShowItem::restored(None).contains(&ShowItem::Grid));
        let left = vec![ShowItem::Gizmos, ShowItem::Navmesh, ShowItem::GameView];
        let saved = ShowItem::saved(&left);
        assert_eq!(ShowItem::restored(Some(&saved)), vec![ShowItem::Gizmos, ShowItem::Navmesh]);
        // An entry the settings do not know yet, and one that is gone.
        let older: Vec<String> = saved.into_iter().filter(|key| key != "!volumes").chain(["gone".to_owned()]).collect();
        assert_eq!(ShowItem::restored(Some(&older)), vec![ShowItem::Gizmos, ShowItem::Volumes, ShowItem::Navmesh]);
    }
}
