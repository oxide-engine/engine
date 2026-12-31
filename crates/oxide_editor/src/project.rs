//! The project open in the editor.
//!
//! The editor is project based: a folder with a
//! `.oxideprj` file is opened, its asset database feeds the Content Browser and its
//! game crate is the one the viewport compiles and launches.
//!
//! All the heavy work (scan, import, thumbnails) runs on worker
//! threads; the interface thread only receives the results. A watcher on
//! `Content/` starts a reimport on its own when a file changes: the
//! assets whose processed output changed are reloaded in the game (hot reload) and
//! the Output Log reports it.

use crate::i18n::{tr, trf};
use crate::log::Level;
use crate::session::Session;
use crate::thumbnails::Thumbnails;
use crate::toasts::Toast;
use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, Context, Entity, Global};
use notify::{EventKind, RecursiveMode, Watcher as _};
use oxide_import::lights::LightMerge;
use oxide_import::{ImportOptions, import};
use oxide_project::manifest::MANIFEST_FILE;
use oxide_project::{AssetDatabase, AssetGuid, AssetKind, AssetMeta, AssetRecord, AssetRegistry, Manifest, Project, TextureRole};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// The result of the last import, for the Import Settings panel and the control API.
#[derive(Debug, Clone, Default)]
pub struct ImportSummary {
    pub reason: String,
    /// Logical paths whose processed output changed.
    pub changed: Vec<String>,
    /// Those to reload in the game: the changed ones plus the glTFs that use them
    /// (the Bevy glTF loader reads the textures inside the glTF itself).
    pub reload: Vec<String>,
    /// Assets with a new path since the last import, as (from, to): renamed
    /// here, or moved outside the editor.
    pub moved: Vec<(String, String)>,
    pub textures_processed: usize,
    pub textures_cached: usize,
    /// The ones cut into tiles.
    pub textures_virtual: usize,
    pub gltf_processed: usize,
    pub splats_processed: usize,
    pub lights_merged: Vec<(String, LightMerge)>,
    pub warnings: Vec<String>,
    /// Errors of the Tarsia scripts, also among the warnings: the game keeps the
    /// scripts of the last import that compiled.
    pub script_errors: Vec<String>,
    pub seconds: f64,
    /// Assets added, modified, moved or removed by the scan.
    pub scan_changes: usize,
}

pub struct OpenProject {
    pub project: Project,
    pub db: Arc<AssetDatabase>,
    pub manifest: Arc<Manifest>,
    /// The role deduced from the glTF materials for each texture.
    pub roles: Arc<HashMap<AssetGuid, TextureRole>>,
    /// The game crate, or why it cannot be found.
    pub game_dir: Result<PathBuf, String>,
    pub last_import: Option<ImportSummary>,
    /// At least one import has finished: the game can start.
    pub imported: bool,
    /// The folders of `Content` on disk, also the empty ones ("" is the root).
    pub dirs: Arc<Vec<String>>,
}

impl OpenProject {
    pub fn content_dir(&self) -> PathBuf {
        self.project.content_dir()
    }

    pub fn record(&self, path: &str) -> Option<&AssetRecord> {
        self.db.by_path(path)
    }

    /// The assets that use `path` (for a buffer or a texture: the glTFs).
    pub fn used_by(&self, record: &AssetRecord) -> Vec<String> {
        let mut users: Vec<String> =
            self.db.dependents(record.guid).into_iter().filter_map(|guid| self.db.get(guid).map(|r| r.path.clone())).collect();
        users.sort();
        users
    }

    /// The processed outputs of a source: (logical path, size).
    pub fn outputs(&self, record: &AssetRecord) -> Vec<(String, u64)> {
        self.manifest
            .entries
            .iter()
            .filter(|(_, entry)| entry.source == record.guid)
            .map(|(path, entry)| (path.clone(), entry.size))
            .collect()
    }

    /// All the `Content` folders, the empty ones too, sorted ("" is the root).
    pub fn folders(&self) -> Vec<String> {
        let mut folders: BTreeSet<String> = self.dirs.iter().cloned().collect();
        folders.insert(String::new());
        for record in self.db.assets.values() {
            let mut path = record.path.as_str();
            while let Some((parent, _)) = path.rsplit_once('/') {
                folders.insert(parent.to_owned());
                path = parent;
            }
        }
        folders.into_iter().collect()
    }

    /// The direct subfolders of `folder`.
    pub fn subfolders(&self, folder: &str) -> Vec<String> {
        self.folders().into_iter().filter(|candidate| parent_folder(candidate) == Some(folder)).collect()
    }

    /// The assets in the folder (or also in the subfolders with `recursive`),
    /// filtered by text and type, in name order.
    pub fn assets(&self, folder: &str, recursive: bool, text: &str, kind: Option<AssetKind>) -> Vec<&AssetRecord> {
        self.assets_of(folder, recursive, text, kind.as_slice())
    }

    /// Like [`Self::assets`], with several types (none: all).
    pub fn assets_of(&self, folder: &str, recursive: bool, text: &str, kinds: &[AssetKind]) -> Vec<&AssetRecord> {
        let text = text.trim().to_lowercase();
        let mut out: Vec<&AssetRecord> = self
            .db
            .assets
            .values()
            .filter(|record| {
                let parent = parent_folder(&record.path).unwrap_or("");
                let in_folder = if recursive {
                    folder.is_empty() || parent == folder || parent.starts_with(&format!("{folder}/"))
                } else {
                    parent == folder
                };
                in_folder
                    // The "Materials" filter also shows instances and functions.
                    && (kinds.is_empty()
                        || kinds.iter().any(|&kind| {
                            record.kind == kind
                                || (kind == AssetKind::Material && matches!(record.kind, AssetKind::MaterialInstance | AssetKind::MaterialFunction))
                        }))
                    && (text.is_empty() || record.path.to_lowercase().contains(&text))
            })
            .collect();
        out.sort_by_key(|record| record.path.to_lowercase());
        out
    }
}

/// `a/b/c.png` → `a/b`; `c.png` → `""`; `""` → `None`.
pub fn parent_folder(path: &str) -> Option<&str> {
    if path.is_empty() {
        return None;
    }
    Some(path.rsplit_once('/').map_or("", |(parent, _)| parent))
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether a file is a level, or one of the tiles it is made of.
pub fn is_of_level(file: &Path, level: &Path) -> bool {
    file == level || oxide_project::companions(&level.to_string_lossy()).iter().any(|folder| file.starts_with(folder))
}

/// All the asset types, in the order of the filters.
pub const ALL_KINDS: [AssetKind; 27] = [
    AssetKind::Scene,
    AssetKind::Actor,
    AssetKind::ProceduralGraph,
    AssetKind::AddonDocument,
    AssetKind::Terrain,
    AssetKind::Gltf,
    AssetKind::Material,
    AssetKind::MaterialInstance,
    AssetKind::MaterialFunction,
    AssetKind::Buffer,
    AssetKind::Texture,
    AssetKind::HdrTexture,
    AssetKind::Shader,
    AssetKind::Effect,
    AssetKind::VectorField,
    AssetKind::Splat,
    AssetKind::Audio,
    AssetKind::AudioMixer,
    AssetKind::Ui,
    AssetKind::UiTheme,
    AssetKind::Locale,
    AssetKind::Font,
    AssetKind::AnimGraph,
    AssetKind::Script,
    AssetKind::WeatherPreset,
    AssetKind::Climate,
    AssetKind::AiQuery,
];

/// English name of an asset type, for the interface.
pub fn kind_label(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Gltf => "glTF Scene",
        AssetKind::Buffer => "Buffer",
        AssetKind::Texture => "Texture",
        AssetKind::HdrTexture => "HDR Texture",
        AssetKind::Shader => "Shader",
        AssetKind::Audio => "Sound",
        AssetKind::AudioMixer => "Audio Mixer",
        AssetKind::AnimGraph => "Animation State Machine",
        AssetKind::Effect => "Particle Effect",
        AssetKind::VectorField => "Vector Field",
        AssetKind::Splat => "Gaussian Splat",
        AssetKind::Terrain => "Terrain",
        AssetKind::Scene => "Scene",
        AssetKind::Material => "Material",
        AssetKind::MaterialInstance => "Material Instance",
        AssetKind::MaterialFunction => "Material Function",
        AssetKind::Ui => "UI",
        AssetKind::UiTheme => "UI Theme",
        AssetKind::Locale => "String Table",
        AssetKind::Font => "Font",
        AssetKind::Script => "Tarsia Script",
        AssetKind::WeatherPreset => "Weather Preset",
        AssetKind::Climate => "Climate",
        AssetKind::AiQuery => oxide_protocol::ai::QUERY_LABEL,
        AssetKind::Actor => oxide_protocol::actors::LABEL,
        AssetKind::ProceduralGraph => "Procedural Graph",
        // Its own type is in the name: `addons::document::look`.
        AssetKind::AddonDocument => "Add-on Document",
    }
}

/// Short name for the control API (`gltf`, `texture`...).
pub fn kind_key(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Gltf => "gltf",
        AssetKind::Buffer => "buffer",
        AssetKind::Texture => "texture",
        AssetKind::HdrTexture => "hdr",
        AssetKind::Shader => "shader",
        AssetKind::Audio => "audio",
        AssetKind::AudioMixer => "audio_mixer",
        AssetKind::AnimGraph => "animation",
        AssetKind::Effect => "effect",
        AssetKind::VectorField => "vector_field",
        AssetKind::Splat => "splat",
        AssetKind::Terrain => "terrain",
        AssetKind::Scene => "scene",
        AssetKind::Material => "material",
        AssetKind::MaterialInstance => "material_instance",
        AssetKind::MaterialFunction => "material_function",
        AssetKind::Ui => "ui",
        AssetKind::UiTheme => "ui_theme",
        AssetKind::Locale => "locale",
        AssetKind::Font => "font",
        AssetKind::Script => "script",
        AssetKind::WeatherPreset => "weather_preset",
        AssetKind::Climate => "climate",
        AssetKind::AiQuery => "ai_query",
        AssetKind::Actor => "actor",
        AssetKind::ProceduralGraph => "procedural_graph",
        AssetKind::AddonDocument => "addon_document",
    }
}

pub fn parse_kind(key: &str) -> Option<AssetKind> {
    ALL_KINDS
        .into_iter()
        .find(|kind| kind_key(*kind) == key)
}

/// An import to do: why, and which sources to redo even if the cache is valid.
#[derive(Debug, Clone, Default)]
struct ImportRequest {
    reason: String,
    force: Vec<String>,
    /// Assets renamed or moved before this import, as (from, to): once it has
    /// finished the new paths exist for the game, and the open level follows.
    moved: Vec<(String, String)>,
}

impl ImportRequest {
    fn merge(&mut self, other: ImportRequest) {
        if !other.reason.is_empty() && !self.reason.contains(&other.reason) {
            if !self.reason.is_empty() {
                self.reason.push_str("; ");
            }
            self.reason.push_str(&other.reason);
        }
        self.force.extend(other.force);
        // An asset renamed twice in a row: who names the first path goes to the last.
        for (from, to) in other.moved {
            for (_, last) in self.moved.iter_mut().filter(|(_, last)| *last == from) {
                last.clone_from(&to);
            }
            self.moved.push((from, to));
        }
    }
}

/// What the worker thread returns after scan and import.
struct ImportOutcome {
    dirs: Vec<String>,
    db: AssetDatabase,
    manifest: Manifest,
    roles: HashMap<AssetGuid, TextureRole>,
    summary: ImportSummary,
    scan_lines: Vec<String>,
}

/// An asset to open as soon as the project knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWhenImported {
    pub path: String,
    /// A level asks first for the changes of the one that is open: not when the control API
    /// opens it, which has nobody to ask.
    pub ask: bool,
}

pub struct ProjectState {
    pub current: Option<OpenProject>,
    /// Scan and import in progress: what they started from.
    pub busy: Option<(String, Instant)>,
    queued: Option<ImportRequest>,
    watcher: Option<(notify::RecommendedWatcher, Receiver<PathBuf>)>,
    /// Files changed on disk waiting for them to settle (one save generates
    /// several events), and since when.
    dirty: Option<(Instant, Vec<String>)>,
    /// Some of them were of the open level: the session is told when they are imported.
    level_written: bool,
    pub thumbnails: Thumbnails,
    /// The asset selected in the Content Browser: the one Details and
    /// Import Settings show, the last clicked of a multiple selection.
    pub selected: Option<String>,
    /// The folder selected in the Content Browser, when no asset is.
    pub selected_folder: Option<String>,
    /// The whole multiple selection (Ctrl and Shift click). It counts only
    /// while it holds the selected asset or folder: a selection made
    /// elsewhere (Show in Content Browser) replaces it.
    pub picked: Vec<crate::content_ops::Item>,
    /// Where a Shift+click range starts.
    pub anchor: Option<crate::content_ops::Item>,
    /// The folder open in the Content Browser ("" is `Content/`).
    pub folder: String,
    /// Search text of the Content Browser: with a text it also searches
    /// in the subfolders.
    pub search: String,
    /// A newly created asset, to open when the import has seen it.
    pub open_when_imported: Option<OpenWhenImported>,
    /// The last asset sought with "Show in Content Browser", numbered.
    pub revealed: Option<(String, u64)>,
    /// Type filters of the Content Browser: none is "All"; with Ctrl more
    /// than one can be chosen.
    pub kind_filter: Vec<AssetKind>,
    /// "In This Level": only the `.ox` files that run in the open level.
    pub in_level_only: bool,
    /// Only what is not committed.
    pub not_committed_only: bool,
    /// Those files, refreshed by whoever shows them
    /// ([`crate::level_scripts::in_level_paths`]).
    pub in_level_paths: std::collections::HashSet<String>,
    /// The assets git does not have as they are (`crate::git`).
    pub not_committed: std::collections::HashSet<String>,
    /// Grows with every project opened: the results of a previous one are discarded.
    generation: u64,
    /// The thumbnails the game draws are being requested.
    asking_thumbnails: bool,
}

struct GlobalProject(Entity<ProjectState>);

impl Global for GlobalProject {}

/// How long the files must stay still before the automatic reimport.
const QUIET: Duration = Duration::from_millis(400);
const TICK: Duration = Duration::from_millis(150);
/// Between two thumbnail requests to the game, and without a game.
const THUMBNAIL_POLL: Duration = Duration::from_millis(200);
const THUMBNAIL_RETRY: Duration = Duration::from_millis(1000);

impl ProjectState {
    pub fn init(cx: &mut App) -> Entity<ProjectState> {
        let state = cx.new(|cx| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(TICK).await;
                    if this.update(cx, |this: &mut ProjectState, cx| this.tick(cx)).is_err() {
                        return;
                    }
                }
            })
            .detach();
            Self {
                current: None,
                busy: None,
                queued: None,
                watcher: None,
                dirty: None,
                level_written: false,
                thumbnails: Thumbnails::new(),
                selected: None,
                selected_folder: None,
                picked: Vec::new(),
                anchor: None,
                folder: String::new(),
                search: String::new(),
                open_when_imported: None,
                revealed: None,
                kind_filter: Vec::new(),
                in_level_only: false,
                not_committed_only: false,
                in_level_paths: Default::default(),
                not_committed: Default::default(),
                generation: 0,
                asking_thumbnails: false,
            }
        });
        cx.set_global(GlobalProject(state.clone()));
        state
    }

    pub fn global(cx: &App) -> Entity<ProjectState> {
        cx.global::<GlobalProject>().0.clone()
    }

    pub fn root(&self) -> Option<&Path> {
        self.current.as_ref().map(|open| open.project.root.as_path())
    }

    /// Opens the project that contains `path` (the folder or its
    /// `.oxideprj` file).
    pub fn open(&mut self, path: &Path, cx: &mut Context<Self>) -> Result<()> {
        let project = Project::discover(path)?;
        self.generation += 1;
        // From here the log speaks about this project.
        let name = project.config.project.name.clone();
        let kept = crate::settings::Settings::global(cx).kept_logs;
        Session::global(cx).update(cx, |session, cx| {
            let header = format!("OxideEngine {}, {name} ({}), process {}", crate::help::version_label(), project.root.display(), std::process::id());
            if let Err(error) = crate::log_files::open(&project.logs_dir(), &header, kept, session.log.entries()) {
                session.log.editor(Level::Warn, trf("The log of this session is not saved: {error}", &[("error", &error)]));
            }
            session.log.divider(Level::Info, name);
            cx.notify();
        });
        let game_dir = project.game_dir().map_err(|err| format!("{err:#}"));
        // The cached database shows right away; the scan updates it.
        let db = AssetDatabase::load(&project);
        let manifest = Manifest::read(&project.imported_dir().join(MANIFEST_FILE)).unwrap_or_default();
        self.thumbnails.set_dir(project.thumbnails_dir());
        self.watcher = start_watcher(&project.content_dir())
            .map_err(|err| log(Level::Warn, trf("Cannot watch {path}: {error}", &[("path", &project.content_dir().display()), ("error", &format!("{err:#}"))]), cx))
            .ok();
        log(
            Level::Info,
            trf("Project \"{name}\" opened from {path}", &[("name", &project.name()), ("path", &project.root.display())]),
            cx,
        );
        if let Err(err) = &game_dir {
            log(Level::Warn, err.clone(), cx);
        }
        // What the engine corrects in the crates of others reaches the projects made before too.
        if let Ok(dir) = &game_dir {
            match oxide_devloop::engine::use_corrected_crates(dir) {
                Ok(added) if added.is_empty() => {}
                Ok(added) => log(Level::Info, trf("Cargo.toml of the project: added the engine's corrected {crates}", &[("crates", &added.join(", "))]), cx),
                Err(err) => log(Level::Warn, trf("Cannot update the Cargo.toml of the project: {error}", &[("error", &format!("{err:#}"))]), cx),
            }
        }
        // The skills of AI agents in the project follow the engine of this editor.
        if let Some(engine) = oxide_devloop::template::engine_root()
            && let Err(err) = oxide_devloop::skills::update_project(&engine, &project.root)
        {
            log(Level::Warn, trf("Cannot update the skills for AI agents: {error}", &[("error", &format!("{err:#}"))]), cx);
        }
        crate::settings::remember_project(&project.root, project.name(), cx);
        let dirs = Arc::new(content_dirs(&project.content_dir()));
        self.current = Some(OpenProject {
            project,
            db: Arc::new(db),
            manifest: Arc::new(manifest),
            roles: Arc::new(HashMap::new()),
            game_dir,
            last_import: None,
            imported: false,
            dirs,
        });
        self.selected = None;
        self.folder = String::new();
        self.search = String::new();
        self.kind_filter.clear();
        self.in_level_only = false;
        self.not_committed_only = false;
        self.busy = None;
        self.queued = None;
        self.dirty = None;
        self.request_import(ImportRequest { reason: tr("Project opened").to_string(), ..Default::default() }, cx);
        cx.notify();
        Ok(())
    }

    /// The level the game starts with outside the editor (`[game] start_level`).
    pub fn start_level(&self) -> Option<&str> {
        self.current.as_ref().and_then(|open| open.project.config.game.start_level.as_deref())
    }

    /// Changes the start level and writes it to the project file.
    pub fn set_start_level(&mut self, level: Option<String>, cx: &mut Context<Self>) -> Result<()> {
        let open = self.current.as_mut().context("no project is open")?;
        if open.project.config.game.start_level == level {
            return Ok(());
        }
        let before = std::mem::replace(&mut open.project.config.game.start_level, level);
        if let Err(error) = open.project.save() {
            open.project.config.game.start_level = before;
            return Err(error);
        }
        cx.notify();
        Ok(())
    }

    /// The README shows when the project opens (`[project] show_readme_on_open`).
    pub fn show_readme_on_open(&self) -> bool {
        self.current.as_ref().is_some_and(|open| open.project.config.project.show_readme_on_open == Some(true))
    }

    /// The start level was renamed (`Some`) or deleted (`None`).
    pub fn start_level_moved(&mut self, from: &str, to: Option<String>, cx: &mut Context<Self>) {
        if self.start_level() == Some(from)
            && let Err(error) = self.set_start_level(to, cx)
        {
            eprintln!("cannot update the start level: {error:#}");
        }
    }

    /// Makes the project use the engine copy in `engine`.
    pub fn update_engine(&mut self, engine: &Path, cx: &mut Context<Self>) -> Result<()> {
        let open = self.current.as_mut().context("no project is open")?;
        oxide_devloop::engine::update_project(&mut open.project, engine)?;
        open.game_dir = open.project.game_dir().map_err(|err| format!("{err:#}"));
        cx.notify();
        Ok(())
    }

    /// Scan and import of the whole project (the cache makes what did not change fast).
    pub fn import_all(&mut self, reason: String, cx: &mut Context<Self>) {
        self.request_import(ImportRequest { reason, ..Default::default() }, cx);
    }

    /// Imports after assets changed path: the open level then names the new ones.
    pub fn import_moved(&mut self, reason: String, moved: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.request_import(ImportRequest { reason, force: Vec::new(), moved }, cx);
    }

    /// Redoes the processed outputs of these sources even if the cache is valid.
    pub fn reimport(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let reason = trf("Reimport {paths}", &[("paths", &paths.join(", "))]);
        self.request_import(ImportRequest { reason, force: paths, ..Default::default() }, cx);
    }

    /// Changes the import settings of a source (in the asset registry) and reimports.
    pub fn update_settings(&mut self, path: &str, change: impl FnOnce(&mut AssetMeta), cx: &mut Context<Self>) -> Result<()> {
        let open = self.current.as_ref().context("no project is open")?;
        AssetRegistry::update(&open.content_dir(), path, change)?;
        self.request_import(ImportRequest { reason: trf("Import settings of {path} changed", &[("path", &path)]), ..Default::default() }, cx);
        Ok(())
    }

    /// Changes a setting of the project file, by its key in the Project Settings; one of
    /// `[import]` reimports what it touches.
    pub fn set_setting(&mut self, key: &str, value: &serde_json::Value, cx: &mut Context<Self>) -> Result<()> {
        let open = self.current.as_mut().context("no project is open")?;
        let config = crate::project_settings::catalog::changed(&open.project, key, value)?;
        if config == open.project.config {
            return Ok(());
        }
        let before = std::mem::replace(&mut open.project.config, config);
        if let Err(error) = open.project.save() {
            open.project.config = before;
            return Err(error);
        }
        if key == "project.name" {
            crate::settings::remember_project(&open.project.root, open.project.name(), cx);
        }
        if key.starts_with("import.") {
            self.request_import(ImportRequest { reason: tr("Project import settings changed").to_string(), ..Default::default() }, cx);
        }
        cx.notify();
        Ok(())
    }

    fn request_import(&mut self, request: ImportRequest, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            match &mut self.queued {
                Some(queued) => queued.merge(request),
                None => self.queued = Some(request),
            }
            return;
        }
        let Some(open) = &self.current else { return };
        let project = open.project.clone();
        let generation = self.generation;
        self.busy = Some((request.reason.clone(), Instant::now()));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let (reason, moved) = (request.reason.clone(), request.moved.clone());
            let outcome = cx.background_executor().spawn(async move { scan_and_import(&project, &request) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = None;
                if std::mem::take(&mut this.level_written) {
                    Session::global(cx).update(cx, |session, _| session.level_was_written());
                }
                match outcome {
                    Ok(mut outcome) => {
                        outcome.summary.reason = reason;
                        outcome.summary.seconds = started.elapsed().as_secs_f64();
                        this.apply_import(outcome, cx);
                    }
                    Err(err) => {
                        let error = format!("{err:#}");
                        // The files did change name: the level follows them anyway.
                        if !moved.is_empty() {
                            Session::global(cx).update(cx, |session, cx| session.reload_assets(Vec::new(), moved, cx));
                        }
                        log(Level::Error, trf("Import failed: {error}", &[("error", &error)]), cx);
                        Toast::error(tr("Import failed")).text(error).show_log().show(cx);
                        // The level waits for the first import: it opens anyway, with
                        // what the previous imports left, instead of waiting forever.
                        if let Some(open) = &mut this.current {
                            open.imported = true;
                        }
                    }
                }
                if let Some(next) = this.queued.take() {
                    this.request_import(next, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn apply_import(&mut self, outcome: ImportOutcome, cx: &mut Context<Self>) {
        let Some(open) = &mut self.current else { return };
        let first = !open.imported;
        let summary = outcome.summary;
        for line in &outcome.scan_lines {
            log(Level::Info, line.clone(), cx);
        }
        for warning in &summary.warnings {
            log(Level::Warn, warning.clone(), cx);
        }
        // Only the new problems: the others have been there since the project was opened.
        let known = open.last_import.as_ref().map(|last| last.warnings.as_slice()).unwrap_or_default();
        let fresh: Vec<&str> = summary
            .warnings
            .iter()
            .filter(|warning| !known.contains(warning) && !summary.script_errors.contains(warning))
            .map(String::as_str)
            .collect();
        // Script errors are shown on opening too: the scripts that run are not the ones on disk.
        let known_scripts = open.last_import.as_ref().map(|last| last.script_errors.as_slice()).unwrap_or_default();
        if summary.script_errors.iter().any(|error| !known_scripts.contains(error)) {
            Toast::warning(tr("A Tarsia script has errors"))
                .text(format!("{}\n\n{}", summary.script_errors.join("\n"), tr("The game keeps the scripts as they were the last time they compiled.")))
                .show_log()
                .show(cx);
        }
        if !first && !fresh.is_empty() {
            let title = if fresh.len() == 1 { tr("An asset was not imported correctly") } else { tr("Some assets were not imported correctly") };
            Toast::warning(title).text(fresh.join("\n")).show_log().show(cx);
        }
        for (path, merge) in &summary.lights_merged {
            if !open.last_import.as_ref().is_some_and(|last| last.lights_merged.iter().any(|(p, m)| p == path && m == merge)) {
                log(
                    Level::Info,
                    trf("{path}: {before} point lights merged into {after} (cells of {cell} m)", &[
                        ("path", path),
                        ("before", &merge.before),
                        ("after", &merge.after),
                        ("cell", &merge.cell),
                    ]),
                    cx,
                );
            }
        }
        let assets = outcome.db.assets.len();
        if first || !summary.changed.is_empty() || summary.scan_changes > 0 {
            log(
                Level::Info,
                trf("Import ({reason}): {assets} assets, {processed} textures compressed, {cached} from cache, {changed} outputs changed, {seconds} s", &[
                    ("reason", &summary.reason),
                    ("assets", &assets),
                    ("processed", &summary.textures_processed),
                    ("cached", &summary.textures_cached),
                    ("changed", &summary.changed.len()),
                    ("seconds", &format!("{:.2}", summary.seconds)),
                ]),
                cx,
            );
        }
        // Hot reload: the game rereads the manifest and reloads what changed.
        if !first && !(summary.reload.is_empty() && summary.moved.is_empty()) {
            let (changed, moved) = (summary.reload.clone(), summary.moved.clone());
            Session::global(cx).update(cx, |session, cx| session.reload_assets(changed, moved, cx));
        }
        open.db = Arc::new(outcome.db);
        open.dirs = Arc::new(outcome.dirs);
        self.thumbnails.forget_keys();
        open.manifest = Arc::new(outcome.manifest);
        open.roles = Arc::new(outcome.roles);
        open.last_import = Some(summary);
        open.imported = true;
        if let Some(OpenWhenImported { path, ask }) = self.open_when_imported.take_if(|asset| open.db.by_path(&asset.path).is_some()) {
            cx.defer(move |cx| match ask {
                true => crate::asset_actions::open_asset(&path, cx),
                false => crate::panels::asset_document::load_scene_in_level(&path, cx),
            });
        }
        if let Some(selected) = &self.selected
            && open.db.by_path(selected).is_none()
        {
            self.selected = None;
        }
        cx.notify();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.thumbnails.drain();
        self.ask_thumbnails(cx);
        if let Some((_, events)) = &self.watcher {
            let content = self.current.as_ref().map(|open| open.content_dir());
            let mut fresh = Vec::new();
            while let Ok(path) = events.try_recv() {
                let relative = content
                    .as_ref()
                    .and_then(|content| path.strip_prefix(content).ok())
                    .map(|relative| relative.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|| path.display().to_string());
                fresh.push(relative);
            }
            if !fresh.is_empty() {
                let (at, paths) = self.dirty.get_or_insert_with(|| (Instant::now(), Vec::new()));
                *at = Instant::now();
                paths.extend(fresh);
            }
        }
        if let Some((at, _)) = &self.dirty
            && at.elapsed() >= QUIET
            && let Some((_, mut paths)) = self.dirty.take()
        {
            paths.sort();
            paths.dedup();
            let content = self.current.as_ref().map(|open| open.content_dir());
            if let Some((content, level)) = content.zip(Session::global(cx).read(cx).scene_path.clone()) {
                self.level_written |= paths.iter().any(|path| is_of_level(&content.join(path), &level));
            }
            // The asset registry also changes by our own hand (scan, Import
            // Settings): only sources count in the message. With only the
            // registry changed the reimport is silent: the import reports
            // what it changes by itself.
            let sources: Vec<&String> = paths.iter().filter(|path| !path.ends_with(oxide_project::registry::REGISTRY_FILE)).collect();
            if sources.is_empty() {
                self.import_all(tr("import settings changed on disk").to_string(), cx);
            } else {
                let list = sources.iter().take(4).map(|path| path.as_str()).collect::<Vec<_>>().join(", ");
                let more = sources.len().saturating_sub(4);
                let list = if more > 0 { format!("{list} (+{more})") } else { list };
                log(Level::Info, trf("Content changed on disk: {paths}", &[("paths", &list)]), cx);
                self.import_all(trf("changed on disk: {paths}", &[("paths", &list)]), cx);
            }
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// The item clicked last: the selected asset, else the selected folder.
    pub fn primary(&self) -> Option<crate::content_ops::Item> {
        use crate::content_ops::Item;
        self.selected.clone().map(Item::Asset).or_else(|| self.selected_folder.clone().map(Item::Folder))
    }

    /// Everything selected in the Content Browser.
    pub fn selection(&self) -> Vec<crate::content_ops::Item> {
        match self.primary() {
            Some(primary) if self.picked.contains(&primary) => self.picked.clone(),
            Some(primary) => vec![primary],
            None => Vec::new(),
        }
    }

    /// Selects `items`; `primary` (the last clicked) is the one Details shows.
    pub fn select(&mut self, items: Vec<crate::content_ops::Item>, primary: Option<crate::content_ops::Item>, cx: &mut Context<Self>) {
        use crate::content_ops::Item;
        let primary = primary.or_else(|| items.last().cloned());
        self.selected = None;
        self.selected_folder = None;
        match &primary {
            Some(Item::Asset(path)) => self.selected = Some(path.clone()),
            Some(Item::Folder(path)) => self.selected_folder = Some(path.clone()),
            None => {}
        }
        self.picked = items;
        cx.notify();
    }

    /// The assets the Content Browser shows now (folder, search, filter).
    pub fn visible_assets(&self) -> Vec<AssetRecord> {
        let Some(open) = &self.current else { return Vec::new() };
        // With a search or a type filter all the subfolders are
        // looked at: the view becomes the flat list of the results.
        open.assets_of(&self.folder, self.filtering(), &self.search, &self.kind_filter)
            .into_iter()
            .filter(|record| !self.in_level_only || self.in_level_paths.contains(&record.path))
            .filter(|record| !self.not_committed_only || self.not_committed.contains(&record.path))
            .cloned()
            .collect()
    }

    /// `true` with a search text or a type filter active.
    pub fn filtering(&self) -> bool {
        !self.search.trim().is_empty() || !self.kind_filter.is_empty() || self.in_level_only || self.not_committed_only
    }

    /// Takes the Content Browser to the folder of the asset and selects it.
    pub fn reveal(&mut self, path: &str, cx: &mut Context<Self>) {
        self.clear_filters();
        self.folder = parent_folder(path).unwrap_or("").to_owned();
        self.selected = Some(path.to_owned());
        let serial = self.revealed.as_ref().map_or(0, |(_, serial)| *serial);
        self.revealed = Some((path.to_owned(), serial + 1));
        cx.notify();
    }

    /// Removes search and type filter.
    pub fn clear_filters(&mut self) {
        self.search.clear();
        self.kind_filter.clear();
        self.in_level_only = false;
        self.not_committed_only = false;
    }

    /// The thumbnail of an asset, if ready; otherwise it asks the worker
    /// threads or the game.
    pub fn thumbnail(&mut self, path: &str) -> Option<PathBuf> {
        let open = self.current.as_ref()?;
        let record = open.db.by_path(path)?;
        self.thumbnails.request(record, &open.content_dir(), &open.db)
    }

    /// The thumbnail of this asset is being made: there will be one in a moment.
    pub fn thumbnail_is_coming(&self, path: &str) -> bool {
        self.current.as_ref().and_then(|open| open.record(path)).is_some_and(|record| self.thumbnails.is_coming(record))
    }

    /// The frames of the thumbnail animation (the effects), if ready.
    pub fn thumbnail_frames(&mut self, path: &str) -> Option<Vec<PathBuf>> {
        let thumbnail = self.thumbnail(path)?;
        self.thumbnails.frames(&thumbnail)
    }

    /// Sends the game the thumbnails it draws itself and collects the finished ones,
    /// at intervals while there are any. Without a game it waits.
    fn ask_thumbnails(&mut self, cx: &mut Context<Self>) {
        if self.asking_thumbnails || !self.thumbnails.has_remote_work() {
            return;
        }
        self.asking_thumbnails = true;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(ask) = this.update(cx, |state: &mut ProjectState, cx| {
                    if !state.thumbnails.has_remote_work() {
                        state.asking_thumbnails = false;
                        return None;
                    }
                    // Not before the game has read what the last import
                    // changed: it would draw the previous file, or the error
                    // material for a new asset, and the picture would stay.
                    let session = Session::global(cx).read(cx);
                    let reloading = session.is_reloading();
                    let client = session.client().filter(|_| !reloading);
                    Some((client, reloading, state.thumbnails.remote_jobs(), state.generation))
                }) else {
                    return;
                };
                let Some((client, reloading, jobs, generation)) = ask else { return };
                let wait = match client {
                    Some(client) => {
                        let params = oxide_protocol::thumbnail::RenderParams { jobs };
                        let reply = cx
                            .background_executor()
                            .spawn(async move {
                                let value = client.call(oxide_protocol::thumbnail::methods::RENDER, Some(serde_json::to_value(&params)?))?;
                                Ok::<_, anyhow::Error>(serde_json::from_value::<oxide_protocol::thumbnail::RenderReply>(value)?)
                            })
                            .await;
                        // A game that does not respond (or cannot make them) is called less often.
                        let wait = if reply.is_ok() { THUMBNAIL_POLL } else { THUMBNAIL_RETRY };
                        let Ok(()) = this.update(cx, |state: &mut ProjectState, cx| {
                            // The responses of a project closed in the meantime do not count.
                            if let Ok(reply) = reply
                                && state.generation == generation
                                && state.thumbnails.remote_done(reply.finished)
                            {
                                cx.notify();
                            }
                        }) else {
                            return;
                        };
                        wait
                    }
                    None if reloading => THUMBNAIL_POLL,
                    None => THUMBNAIL_RETRY,
                };
                cx.background_executor().timer(wait).await;
            }
        })
        .detach();
    }
}

fn log(level: Level, text: String, cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| {
        session.log.editor(level, text);
        cx.notify();
    });
}

/// The folders under `content`, as content paths, without the hidden ones
/// (a name starting with a dot), which the scan skips too.
pub fn content_dirs(content: &Path) -> Vec<String> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || oxide_project::is_data_folder(&name) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            walk(&entry.path(), &path, out);
            out.push(path);
        }
    }
    let mut out = Vec::new();
    walk(content, "", &mut out);
    out.sort();
    out
}

fn start_watcher(content: &Path) -> Result<(notify::RecommendedWatcher, Receiver<PathBuf>)> {
    let (sender, receiver) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if !matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)) {
            return;
        }
        // A folder counts when it appears, goes or is renamed (it shows in the
        // Content Browser even when empty), not when a file inside it changes.
        let folder_change = !matches!(event.kind, EventKind::Modify(notify::event::ModifyKind::Data(_) | notify::event::ModifyKind::Metadata(_) | notify::event::ModifyKind::Any));
        for path in event.paths {
            // What an add-on keeps next to its documents is its own.
            let data = path.iter().any(|part| oxide_project::is_data_folder(&part.to_string_lossy()));
            let ignored = data || path.extension().is_some_and(|ext| ext == "tmp") || (path.is_dir() && !folder_change);
            if !ignored {
                let _ = sender.send(path);
            }
        }
    })?;
    watcher.watch(content, RecursiveMode::Recursive)?;
    Ok((watcher, receiver))
}

/// In the worker thread: scan, import, manifest comparison.
fn scan_and_import(project: &Project, request: &ImportRequest) -> Result<ImportOutcome> {
    let imported = project.imported_dir();
    let before = Manifest::read(&imported.join(MANIFEST_FILE)).unwrap_or_default();
    // Forced reimport: the processed outputs of those sources are removed, so
    // the import redoes them even if the cache key did not change.
    if !request.force.is_empty() {
        let previous = AssetDatabase::load(project);
        for path in &request.force {
            let Some(record) = previous.by_path(path) else { continue };
            for entry in before.entries.values().filter(|entry| entry.source == record.guid) {
                std::fs::remove_file(imported.join(&entry.blob)).ok();
            }
        }
    }
    let (mut db, scan) = AssetDatabase::scan(project)?;
    // Moved in Explorer or by git: the files that named the old paths follow.
    let references_fixed = crate::asset_actions::fix_moved_references(&project.content_dir(), &db, &scan.moved);
    if !references_fixed.is_empty() {
        db = AssetDatabase::scan(project)?.0;
    }
    db.save(project)?;
    let options = ImportOptions::for_project(project)?;
    let report = import(project, &db, &options)?;
    let after = Manifest::read(&imported.join(MANIFEST_FILE))?;
    let mut changed = oxide_import::import::changed_paths(&before, &after);
    // A forced reimport also reloads what came out identical.
    for path in &request.force {
        if let Some(record) = db.by_path(path) {
            for (logical, entry) in &after.entries {
                if entry.source == record.guid && !changed.contains(logical) {
                    changed.push(logical.clone());
                }
            }
        }
    }
    // Facet turned off: its files left the manifest, and the model must be
    // spawned again with its normal meshes.
    for logical in before.entries.keys().filter(|logical| !after.entries.contains_key(*logical)) {
        if let Some(model) = logical.strip_suffix(".facet")
            && !changed.iter().any(|path| path == model)
        {
            changed.push(model.to_owned());
        }
        // Nothing collides any more: the file is named, the model stays.
        if logical.ends_with(&format!(".{}", oxide_project::collision::COLLISION_EXTENSION)) {
            changed.push(logical.clone());
        }
    }
    changed.sort();
    let mut reload = changed.clone();
    for logical in &changed {
        let Some(entry) = after.entries.get(logical) else { continue };
        for user in db.dependents(entry.source).into_iter().filter_map(|guid| db.get(guid)) {
            if user.kind == AssetKind::Gltf && !reload.contains(&user.path) {
                reload.push(user.path.clone());
            }
        }
    }

    let mut scan_lines = Vec::new();
    for path in &scan.added {
        scan_lines.push(trf("Asset added: {path}", &[("path", path)]));
    }
    for path in &scan.changed {
        scan_lines.push(trf("Asset modified: {path}", &[("path", path)]));
    }
    for (from, to) in &scan.moved {
        scan_lines.push(trf("Asset moved: {from} → {to}", &[("from", from), ("to", to)]));
    }
    for path in &scan.removed {
        scan_lines.push(trf("Asset removed: {path}", &[("path", path)]));
    }
    if !references_fixed.is_empty() {
        scan_lines.push(trf("Moved assets: references updated in {files}", &[("files", &references_fixed.join(", "))]));
    }
    // Too many lines on the first import of a big project: the count is enough.
    if scan_lines.len() > 20 {
        let total = scan_lines.len();
        scan_lines.truncate(5);
        scan_lines.push(trf("… and {count} more asset changes", &[("count", &(total - 5))]));
    }

    let roles = texture_roles(project, &db);
    let summary = ImportSummary {
        reason: String::new(),
        changed,
        reload,
        moved: request.moved.iter().chain(&scan.moved).cloned().collect(),
        textures_processed: report.textures_processed,
        textures_cached: report.textures_cached,
        textures_virtual: report.textures_virtual,
        gltf_processed: report.gltf_processed,
        splats_processed: report.splats_processed,
        lights_merged: report.lights_merged,
        warnings: report.warnings,
        script_errors: report.script_errors,
        seconds: 0.0,
        scan_changes: scan.added.len() + scan.changed.len() + scan.moved.len() + scan.removed.len(),
    };
    Ok(ImportOutcome { dirs: content_dirs(&project.content_dir()), db, manifest: after, roles, summary, scan_lines })
}

/// The role of every texture deduced from the glTF materials (as the import does).
fn texture_roles(project: &Project, db: &AssetDatabase) -> HashMap<AssetGuid, TextureRole> {
    let content = project.content_dir();
    let mut roles = HashMap::new();
    for record in db.assets.values().filter(|record| record.kind == AssetKind::Gltf) {
        let Ok(bytes) = std::fs::read(content.join(&record.path)) else { continue };
        let Ok(doc) = oxide_project::gltf::parse_document(&bytes) else { continue };
        for (image, role) in oxide_project::gltf::image_roles(&doc) {
            let Some(uri) = doc["images"][image]["uri"].as_str() else { continue };
            let target = oxide_project::gltf::resolve_uri(&record.path, uri);
            if let Some(texture) = db.by_path(&target) {
                roles
                    .entry(texture.guid)
                    .and_modify(|current| *current = oxide_project::gltf::stronger(*current, role))
                    .or_insert(role);
            }
        }
    }
    roles
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_folders() {
        assert_eq!(parent_folder("a/b/c.png"), Some("a/b"));
        assert_eq!(parent_folder("c.png"), Some(""));
        assert_eq!(parent_folder(""), None);
        assert_eq!(file_name("a/b/c.png"), "c.png");
    }

    #[test]
    fn a_large_world_is_its_file_and_its_tiles() {
        let level = Path::new("C:\\game\\content\\levels\\city.scn.ron");
        let of_level = |file: &str| is_of_level(&Path::new("C:\\game\\content").join(file), level);
        assert!(of_level("levels/city.scn.ron") && of_level("levels/city.tiles/x0_y-256.oxtile"));
        assert!(!of_level("levels/city 2.scn.ron") && !of_level("levels/city 2.tiles/x0_y0.oxtile") && !of_level("models/city.glb"));
    }

    #[test]
    fn kinds_round_trip() {
        for kind in ALL_KINDS {
            assert_eq!(parse_kind(kind_key(kind)), Some(kind));
        }
    }

    #[test]
    fn requests_merge_reasons_and_forced_paths() {
        let mut request = ImportRequest { reason: "a".into(), force: vec!["x".into()], moved: vec![("m".into(), "n".into())] };
        request.merge(ImportRequest { reason: "b".into(), force: vec!["y".into()], moved: vec![("n".into(), "o".into())] });
        request.merge(ImportRequest { reason: "a".into(), ..Default::default() });
        assert_eq!(request.reason, "a; b");
        assert_eq!(request.force, ["x", "y"]);
        let moved = [("m", "o"), ("n", "o")].map(|(from, to)| (from.to_owned(), to.to_owned()));
        assert_eq!(request.moved, moved);
    }
}
