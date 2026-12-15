//! Il progetto aperto nell'editor.
//!
//! L'editor è basato sul progetto, come Unreal: si apre una cartella con
//! file `.oxideprj`, il suo database degli asset alimenta il Content Browser e il
//! suo crate di gioco è quello che il viewport compila e lancia.
//!
//! Tutto il lavoro pesante (scansione, import, miniature) gira in thread di
//! lavoro; il thread dell'interfaccia riceve solo i risultati. Un watcher su
//! `Content/` fa partire da solo un reimport quando un file cambia: gli
//! asset il cui processato è cambiato si ricaricano nel gioco (hot reload) e
//! l'Output Log lo segnala.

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

/// Il risultato dell'ultimo import, per il pannello Import Settings e la control API.
#[derive(Debug, Clone, Default)]
pub struct ImportSummary {
    pub reason: String,
    /// Percorsi logici il cui processato è cambiato.
    pub changed: Vec<String>,
    /// Quelli da ricaricare nel gioco: i cambiati più i glTF che li usano
    /// (il loader glTF di Bevy legge le texture dentro il glTF stesso).
    pub reload: Vec<String>,
    pub textures_processed: usize,
    pub textures_cached: usize,
    pub gltf_processed: usize,
    pub splats_processed: usize,
    pub lights_merged: Vec<(String, LightMerge)>,
    pub warnings: Vec<String>,
    pub seconds: f64,
    /// Asset aggiunti, modificati, spostati o rimossi dalla scansione.
    pub scan_changes: usize,
}

pub struct OpenProject {
    pub project: Project,
    pub db: Arc<AssetDatabase>,
    pub manifest: Arc<Manifest>,
    /// Il ruolo dedotto dai materiali glTF per ogni texture.
    pub roles: Arc<HashMap<AssetGuid, TextureRole>>,
    /// Il crate del gioco, o perché non si trova.
    pub game_dir: Result<PathBuf, String>,
    pub last_import: Option<ImportSummary>,
    /// Almeno un import è finito: il gioco può partire.
    pub imported: bool,
}

impl OpenProject {
    pub fn content_dir(&self) -> PathBuf {
        self.project.content_dir()
    }

    pub fn record(&self, path: &str) -> Option<&AssetRecord> {
        self.db.by_path(path)
    }

    /// Gli asset che usano `path` (per un buffer o una texture: i glTF).
    pub fn used_by(&self, record: &AssetRecord) -> Vec<String> {
        let mut users: Vec<String> =
            self.db.dependents(record.guid).into_iter().filter_map(|guid| self.db.get(guid).map(|r| r.path.clone())).collect();
        users.sort();
        users
    }

    /// I processati di una sorgente: (percorso logico, dimensione).
    pub fn outputs(&self, record: &AssetRecord) -> Vec<(String, u64)> {
        self.manifest
            .entries
            .iter()
            .filter(|(_, entry)| entry.source == record.guid)
            .map(|(path, entry)| (path.clone(), entry.size))
            .collect()
    }

    /// Tutte le cartelle di `Content` che contengono asset, ordinate ("" è la radice).
    pub fn folders(&self) -> Vec<String> {
        let mut folders = BTreeSet::new();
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

    /// Le sottocartelle dirette di `folder`.
    pub fn subfolders(&self, folder: &str) -> Vec<String> {
        self.folders().into_iter().filter(|candidate| parent_folder(candidate) == Some(folder)).collect()
    }

    /// Gli asset nella cartella (o anche nelle sottocartelle con `recursive`),
    /// filtrati per testo e tipo, in ordine di nome.
    pub fn assets(&self, folder: &str, recursive: bool, text: &str, kind: Option<AssetKind>) -> Vec<&AssetRecord> {
        self.assets_of(folder, recursive, text, kind.as_slice())
    }

    /// Come [`Self::assets`], con più tipi (nessuno: tutti).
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
                    // Il filtro "Materials" mostra anche istanze e funzioni.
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

/// Tutti i tipi di asset, nell'ordine dei filtri.
pub const ALL_KINDS: [AssetKind; 21] = [
    AssetKind::Scene,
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
];

/// Nome inglese di un tipo di asset, per l'interfaccia.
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
    }
}

/// Nome breve per la control API (`gltf`, `texture`...).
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
    }
}

pub fn parse_kind(key: &str) -> Option<AssetKind> {
    ALL_KINDS
        .into_iter()
        .find(|kind| kind_key(*kind) == key)
}

/// Un import da fare: perché, e quali sorgenti rifare anche se la cache è valida.
#[derive(Debug, Clone, Default)]
struct ImportRequest {
    reason: String,
    force: Vec<String>,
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
    }
}

/// Quello che il thread di lavoro restituisce dopo scansione e import.
struct ImportOutcome {
    db: AssetDatabase,
    manifest: Manifest,
    roles: HashMap<AssetGuid, TextureRole>,
    summary: ImportSummary,
    scan_lines: Vec<String>,
}

pub struct ProjectState {
    pub current: Option<OpenProject>,
    /// Scansione e import in corso: da cosa sono partiti.
    pub busy: Option<(String, Instant)>,
    queued: Option<ImportRequest>,
    watcher: Option<(notify::RecommendedWatcher, Receiver<PathBuf>)>,
    /// File cambiati su disco in attesa che si calmino (un salvataggio genera
    /// più eventi), e da quando.
    dirty: Option<(Instant, Vec<String>)>,
    pub thumbnails: Thumbnails,
    /// L'asset selezionato nel Content Browser.
    pub selected: Option<String>,
    /// La cartella aperta nel Content Browser ("" è `Content/`).
    pub folder: String,
    /// Testo di ricerca del Content Browser: con un testo si cerca anche
    /// nelle sottocartelle.
    pub search: String,
    /// Un asset appena creato, da aprire quando l'import l'ha visto.
    pub open_when_imported: Option<String>,
    /// L'ultimo asset cercato con "Show in Content Browser", numerato.
    pub revealed: Option<(String, u64)>,
    /// Filtri per tipo del Content Browser: nessuno è "All"; con Ctrl se ne
    /// sceglie più di uno.
    pub kind_filter: Vec<AssetKind>,
    /// "In This Level": only the `.ox` files that run in the open level.
    pub in_level_only: bool,
    /// Those files, refreshed by whoever shows them
    /// ([`crate::level_scripts::in_level_paths`]).
    pub in_level_paths: std::collections::HashSet<String>,
    /// Cresce a ogni progetto aperto: i risultati di uno precedente si scartano.
    generation: u64,
    /// Le miniature che disegna il gioco si stanno chiedendo.
    asking_thumbnails: bool,
}

struct GlobalProject(Entity<ProjectState>);

impl Global for GlobalProject {}

/// Quanto devono restare fermi i file prima del reimport automatico.
const QUIET: Duration = Duration::from_millis(400);
const TICK: Duration = Duration::from_millis(150);
/// Fra due richieste di miniature al gioco, e senza gioco.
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
                thumbnails: Thumbnails::new(),
                selected: None,
                folder: String::new(),
                search: String::new(),
                open_when_imported: None,
                revealed: None,
                kind_filter: Vec::new(),
                in_level_only: false,
                in_level_paths: Default::default(),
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
        // Da qui il log parla di questo progetto.
        let name = project.config.project.name.clone();
        Session::global(cx).update(cx, |session, cx| {
            session.log.divider(Level::Info, name);
            cx.notify();
        });
        let game_dir = project.game_dir().map_err(|err| format!("{err:#}"));
        // Il database in cache si mostra subito; la scansione lo aggiorna.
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
        crate::settings::remember_project(&project.root, project.name(), cx);
        self.current = Some(OpenProject {
            project,
            db: Arc::new(db),
            manifest: Arc::new(manifest),
            roles: Arc::new(HashMap::new()),
            game_dir,
            last_import: None,
            imported: false,
        });
        self.selected = None;
        self.folder = String::new();
        self.search = String::new();
        self.kind_filter.clear();
        self.in_level_only = false;
        self.busy = None;
        self.queued = None;
        self.dirty = None;
        self.request_import(ImportRequest { reason: tr("Project opened").to_string(), force: Vec::new() }, cx);
        cx.notify();
        Ok(())
    }

    /// Il livello con cui parte il gioco fuori dall'editor (`[game] start_level`).
    pub fn start_level(&self) -> Option<&str> {
        self.current.as_ref().and_then(|open| open.project.config.game.start_level.as_deref())
    }

    /// Cambia il livello iniziale e lo scrive nel file di progetto.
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

    /// Il livello iniziale è stato rinominato (`Some`) o eliminato (`None`).
    pub fn start_level_moved(&mut self, from: &str, to: Option<String>, cx: &mut Context<Self>) {
        if self.start_level() == Some(from)
            && let Err(error) = self.set_start_level(to, cx)
        {
            eprintln!("cannot update the start level: {error:#}");
        }
    }

    /// Fa usare al progetto la copia dell'engine in `engine`.
    pub fn update_engine(&mut self, engine: &Path, cx: &mut Context<Self>) -> Result<()> {
        let open = self.current.as_mut().context("no project is open")?;
        oxide_devloop::engine::update_project(&mut open.project, engine)?;
        open.game_dir = open.project.game_dir().map_err(|err| format!("{err:#}"));
        cx.notify();
        Ok(())
    }

    /// Scansione e import di tutto il progetto (la cache rende veloce ciò che non è cambiato).
    pub fn import_all(&mut self, reason: String, cx: &mut Context<Self>) {
        self.request_import(ImportRequest { reason, force: Vec::new() }, cx);
    }

    /// Rifà i processati di queste sorgenti anche se la cache è valida.
    pub fn reimport(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let reason = trf("Reimport {paths}", &[("paths", &paths.join(", "))]);
        self.request_import(ImportRequest { reason, force: paths }, cx);
    }

    /// Changes the import settings of a source (in the asset registry) and reimports.
    pub fn update_settings(&mut self, path: &str, change: impl FnOnce(&mut AssetMeta), cx: &mut Context<Self>) -> Result<()> {
        let open = self.current.as_ref().context("no project is open")?;
        AssetRegistry::update(&open.content_dir(), path, change)?;
        self.request_import(ImportRequest { reason: trf("Import settings of {path} changed", &[("path", &path)]), force: Vec::new() }, cx);
        Ok(())
    }

    /// Cambia `[import]` nel file di progetto e reimporta.
    pub fn update_project_import(&mut self, change: impl FnOnce(&mut oxide_project::project::ImportSection), cx: &mut Context<Self>) -> Result<()> {
        let open = self.current.as_mut().context("no project is open")?;
        change(&mut open.project.config.import);
        open.project.save()?;
        self.request_import(ImportRequest { reason: tr("Project import settings changed").to_string(), force: Vec::new() }, cx);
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
            let reason = request.reason.clone();
            let outcome = cx.background_executor().spawn(async move { scan_and_import(&project, &request) }).await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = None;
                match outcome {
                    Ok(mut outcome) => {
                        outcome.summary.reason = reason;
                        outcome.summary.seconds = started.elapsed().as_secs_f64();
                        this.apply_import(outcome, cx);
                    }
                    Err(err) => {
                        let error = format!("{err:#}");
                        log(Level::Error, trf("Import failed: {error}", &[("error", &error)]), cx);
                        Toast::error(tr("Import failed")).text(error).show_log().show(cx);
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
        // Solo i problemi nuovi: gli altri ci sono già da quando si è aperto il progetto.
        let known = open.last_import.as_ref().map(|last| last.warnings.as_slice()).unwrap_or_default();
        let fresh: Vec<&str> = summary.warnings.iter().filter(|warning| !known.contains(warning)).map(String::as_str).collect();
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
        // Hot reload: il gioco rilegge il manifest e ricarica ciò che è cambiato.
        if !first && !summary.reload.is_empty() {
            let changed = summary.reload.clone();
            Session::global(cx).update(cx, |session, cx| session.reload_assets(changed, cx));
        }
        open.db = Arc::new(outcome.db);
        self.thumbnails.forget_keys();
        open.manifest = Arc::new(outcome.manifest);
        open.roles = Arc::new(outcome.roles);
        open.last_import = Some(summary);
        open.imported = true;
        if let Some(path) = self.open_when_imported.take_if(|path| open.db.by_path(path).is_some()) {
            cx.defer(move |cx| crate::asset_actions::open_asset(&path, cx));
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

    /// Gli asset che il Content Browser mostra ora (cartella, ricerca, filtro).
    pub fn visible_assets(&self) -> Vec<AssetRecord> {
        let Some(open) = &self.current else { return Vec::new() };
        // Con una ricerca o un filtro per tipo si guarda in tutte le
        // sottocartelle: la vista diventa l'elenco piatto dei risultati.
        open.assets_of(&self.folder, self.filtering(), &self.search, &self.kind_filter)
            .into_iter()
            .filter(|record| !self.in_level_only || self.in_level_paths.contains(&record.path))
            .cloned()
            .collect()
    }

    /// `true` con un testo di ricerca o un filtro per tipo attivo.
    pub fn filtering(&self) -> bool {
        !self.search.trim().is_empty() || !self.kind_filter.is_empty() || self.in_level_only
    }

    /// Porta il Content Browser alla cartella dell'asset e lo seleziona.
    pub fn reveal(&mut self, path: &str, cx: &mut Context<Self>) {
        self.clear_filters();
        self.folder = parent_folder(path).unwrap_or("").to_owned();
        self.selected = Some(path.to_owned());
        let serial = self.revealed.as_ref().map_or(0, |(_, serial)| *serial);
        self.revealed = Some((path.to_owned(), serial + 1));
        cx.notify();
    }

    /// Toglie ricerca e filtro per tipo.
    pub fn clear_filters(&mut self) {
        self.search.clear();
        self.kind_filter.clear();
        self.in_level_only = false;
    }

    /// La miniatura di un asset, se pronta; altrimenti la chiede ai thread di
    /// lavoro o al gioco.
    pub fn thumbnail(&mut self, path: &str) -> Option<PathBuf> {
        let open = self.current.as_ref()?;
        let record = open.db.by_path(path)?;
        self.thumbnails.request(record, &open.content_dir(), &open.db)
    }

    /// I fotogrammi dell'animazione della miniatura (gli effetti), se pronti.
    pub fn thumbnail_frames(&mut self, path: &str) -> Option<Vec<PathBuf>> {
        let thumbnail = self.thumbnail(path)?;
        self.thumbnails.frames(&thumbnail)
    }

    /// Manda al gioco le miniature che disegna lui e raccoglie quelle finite,
    /// a intervalli finché ce ne sono. Senza gioco si aspetta.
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
                    let client = Session::global(cx).read(cx).client();
                    Some((client, state.thumbnails.remote_jobs(), state.generation))
                }) else {
                    return;
                };
                let Some((client, jobs, generation)) = ask else { return };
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
                        // Un gioco che non risponde (o che non sa farle) si richiama più di rado.
                        let wait = if reply.is_ok() { THUMBNAIL_POLL } else { THUMBNAIL_RETRY };
                        let Ok(()) = this.update(cx, |state: &mut ProjectState, cx| {
                            // Le risposte di un progetto chiuso nel frattempo non contano.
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

fn start_watcher(content: &Path) -> Result<(notify::RecommendedWatcher, Receiver<PathBuf>)> {
    let (sender, receiver) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else { return };
        if !matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)) {
            return;
        }
        for path in event.paths {
            let ignored = path.extension().is_some_and(|ext| ext == "tmp") || path.is_dir();
            if !ignored {
                let _ = sender.send(path);
            }
        }
    })?;
    watcher.watch(content, RecursiveMode::Recursive)?;
    Ok((watcher, receiver))
}

/// Nel thread di lavoro: scansione, import, confronto dei manifest.
fn scan_and_import(project: &Project, request: &ImportRequest) -> Result<ImportOutcome> {
    let imported = project.imported_dir();
    let before = Manifest::read(&imported.join(MANIFEST_FILE)).unwrap_or_default();
    // Reimport forzato: si tolgono i processati di quelle sorgenti, così
    // l'import li rifà anche se la chiave della cache non è cambiata.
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
    // Un reimport forzato ricarica anche ciò che è uscito identico.
    for path in &request.force {
        if let Some(record) = db.by_path(path) {
            for (logical, entry) in &after.entries {
                if entry.source == record.guid && !changed.contains(logical) {
                    changed.push(logical.clone());
                }
            }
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
    // Troppe righe al primo import di un progetto grande: basta il conteggio.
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
        textures_processed: report.textures_processed,
        textures_cached: report.textures_cached,
        gltf_processed: report.gltf_processed,
        splats_processed: report.splats_processed,
        lights_merged: report.lights_merged,
        warnings: report.warnings,
        seconds: 0.0,
        scan_changes: scan.added.len() + scan.changed.len() + scan.moved.len() + scan.removed.len(),
    };
    Ok(ImportOutcome { db, manifest: after, roles, summary, scan_lines })
}

/// Il ruolo di ogni texture dedotto dai materiali glTF (come fa l'import).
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
    fn kinds_round_trip() {
        for kind in ALL_KINDS {
            assert_eq!(parse_kind(kind_key(kind)), Some(kind));
        }
    }

    #[test]
    fn requests_merge_reasons_and_forced_paths() {
        let mut request = ImportRequest { reason: "a".into(), force: vec!["x".into()] };
        request.merge(ImportRequest { reason: "b".into(), force: vec!["y".into()] });
        request.merge(ImportRequest { reason: "a".into(), force: vec![] });
        assert_eq!(request.reason, "a; b");
        assert_eq!(request.force, ["x", "y"]);
    }
}
