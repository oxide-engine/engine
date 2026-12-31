//! The add-ons in the editor (`docs/addons.md`): programs apart that bring panels, commands
//! and types of document.
//!
//! [`Addons`] is the only one that knows them: which are on, which run, what their panels
//! show, the work they do. An add-on starts when something of it is needed, a panel on the
//! screen, a document, a command, and never because a project contains it. The interface
//! never waits for one: a program that hangs or ends leaves a message in its panels.
//!
//! What an add-on asks of the editor goes through [`crate::control::dispatch`], the same as
//! `oxide editor …`.

use crate::actions::{Act, AddonAct, CommandDef};
use crate::i18n::{tr, trf};
use crate::log::Level;
use crate::panels::{AddonPanelDef, PanelKind};
use crate::project::ProjectState;
use crate::session::Session;
use crate::toasts::{Toast, ToastId, Toasts};
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, anyhow, bail};
use gpui::{App, AppContext as _, Context, Entity, Global, WeakEntity};
use oxide_addon_host::fetch::{self, Fetch};
use oxide_addon_host::program::{Event, Program, built};
use oxide_addon_host::store::find_update;
use oxide_addon_host::{Addon, Store};
use oxide_protocol::addon::{
    API, CommandRun, DocumentText, DownloadState, DownloadStatus, Element, Hello, Manifest, Message, PanelEvent, PanelRef, PanelSet, Place, ProjectPaths, Release,
    Task, TaskState, TaskUpdate, methods,
};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

pub mod document;
pub mod panel;
pub mod preview;
pub mod timeline;
pub mod view;
pub mod window;

pub use panel::AddonPanel;

/// How often what the add-ons say is looked at, with some that run and without.
const TICK: Duration = Duration::from_millis(8);
const IDLE: Duration = Duration::from_millis(120);
/// How often `addons.json` and the packages the user works on are looked at.
const LOOK: Duration = Duration::from_secs(1);
/// A program that has not answered for this long is not answering.
const PATIENCE: Duration = Duration::from_secs(10);
/// The first start may wait for the antivirus.
const HELLO_PATIENCE: Duration = Duration::from_secs(20);
const PING_EVERY: Duration = Duration::from_secs(3);
/// What a hand does in a panel is told at most this often, until it is done.
const EVENT_EVERY: Duration = Duration::from_millis(33);
const LOG_LINES: usize = 500;
/// Tasks that are over stay in the list for a while, for who asks later.
const OLD_TASKS: usize = 50;

/// Where a view is: a panel, and the document for those of a document.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Spot {
    pub addon: String,
    pub panel: String,
    pub document: Option<String>,
}

/// Who waits for the end of a command.
type Waiter = SyncSender<Result<Value, String>>;

enum Asked {
    Hello,
    Ping,
    Command { task: u64 },
}

struct Running {
    program: Program,
    generation: u64,
    since: Instant,
    ready: bool,
    asked: HashMap<u64, (Asked, Instant)>,
    pinged: Instant,
    /// Of the program, when it started: a linked one starts again when it is built again.
    built: Option<SystemTime>,
    /// The panels it was told are on the screen.
    shown: HashSet<Spot>,
}

/// How an add-on is doing, for its panels.
#[derive(Debug, Clone, PartialEq)]
pub enum Health {
    /// Its panels are only names in the layout.
    Missing,
    Off,
    /// It cannot be used: why.
    Broken(String),
    Idle,
    Starting,
    Running,
    NotAnswering,
    /// It ended by itself: the last lines it wrote.
    Stopped(String),
    /// The user stopped it: it starts again only for who asks for it.
    Halted,
}

/// An element and what is done to it.
type Touched = (Spot, String, String);

/// The numbers of the gestures ([`PanelEvent::gesture`]).
#[derive(Default)]
struct Gestures {
    last: u64,
    /// Those that go on.
    open: HashMap<Touched, u64>,
}

impl Gestures {
    /// The one that an event belongs to.
    fn number(&mut self, touched: &Touched, done: bool) -> u64 {
        let number = self.open.remove(touched).unwrap_or_else(|| {
            self.last += 1;
            self.last
        });
        if !done {
            self.open.insert(touched.clone(), number);
        }
        number
    }
}

struct TaskEntry {
    task: Task,
    /// `false` for one that has not said yet that it goes on: it may answer at once.
    shown: bool,
    waiters: Vec<Waiter>,
    toast: Option<ToastId>,
    ended: Option<Instant>,
    /// A person started it: its failure is told.
    by_hand: bool,
}

pub struct Addons {
    store: Option<Store>,
    stamp: Option<SystemTime>,
    list: Vec<Addon>,
    /// Translations of the add-ons, in the language of the editor.
    words: HashMap<String, HashMap<String, String>>,
    running: HashMap<String, Running>,
    stopped: HashMap<String, String>,
    halted: HashSet<String>,
    logs: HashMap<String, VecDeque<String>>,
    views: HashMap<Spot, Arc<Element>>,
    tasks: Vec<TaskEntry>,
    pub(crate) fetches: HashMap<(String, String), Arc<Fetch>>,
    /// The newer versions that were found.
    updates: HashMap<String, Release>,
    /// The add-ons whose address is being read.
    looking: HashSet<String>,
    /// The latest of what the hand is doing, when it is too early to tell it.
    later: HashMap<Touched, PanelEvent>,
    told: HashMap<Touched, Instant>,
    gestures: Gestures,
    /// The panels on the screen, also of add-ons that do not run.
    on_screen: HashSet<Spot>,
    next: u64,
    events: Sender<(String, u64, Event)>,
    selection: Vec<u64>,
    project: Option<PathBuf>,
}

struct GlobalAddons(Entity<Addons>);

impl Global for GlobalAddons {}

// ---- What the rest of the editor asks for without a context --------------------

pub const ICON_PREFIX: &str = "addon@";

static ICONS: RwLock<Option<HashMap<String, Vec<u8>>>> = RwLock::new(None);
static PANELS: RwLock<Vec<&'static AddonPanelDef>> = RwLock::new(Vec::new());

/// The bytes of an icon of a package; one that is missing is the icon of the add-ons.
pub fn icon_bytes(name: &str) -> Option<Vec<u8>> {
    ICONS.read().unwrap().as_ref()?.get(name).cloned()
}

/// The panels of the add-ons, also those that are only in a saved layout.
pub fn panel_defs() -> Vec<&'static AddonPanelDef> {
    PANELS.read().unwrap().clone()
}

/// The same text, for the tables of the editor that hold static ones. The texts of the
/// manifests are few, and each is kept once.
fn keep(text: &str) -> &'static str {
    static KEPT: Mutex<Option<HashSet<&'static str>>> = Mutex::new(None);
    let mut kept = KEPT.lock().unwrap();
    let kept = kept.get_or_insert_default();
    if let Some(known) = kept.get(text) {
        return known;
    }
    let new: &'static str = Box::leak(text.to_owned().into_boxed_str());
    kept.insert(new);
    new
}

/// The name of an icon said by an add-on: one of its package, or one of the editor.
pub fn icon_name(addon: &str, icon: &str) -> &'static str {
    let own = format!("{ICON_PREFIX}{addon}@{icon}");
    if ICONS.read().unwrap().as_ref().is_some_and(|icons| icons.contains_key(&own)) {
        return keep(&own);
    }
    if crate::icons::exists(icon) { keep(icon) } else { "add-on" }
}

// ---- The panels as those of the editor -----------------------------------------

#[derive(Default)]
struct PanelEntities(HashMap<&'static str, Entity<AddonPanel>>);

impl Global for PanelEntities {}

/// All the panels there are, those of the documents and of the dialogs too.
#[derive(Default)]
struct MadePanels(Vec<WeakEntity<AddonPanel>>);

impl Global for MadePanels {}

fn made(panel: WeakEntity<AddonPanel>, cx: &mut App) {
    let panels = &mut cx.default_global::<MadePanels>().0;
    panels.retain(|panel| panel.upgrade().is_some());
    panels.push(panel);
}

/// The panel of the dock; it was made when its name became known ([`add_panel`]).
pub fn panel_entity(def: &AddonPanelDef, cx: &App) -> Entity<AddonPanel> {
    cx.global::<PanelEntities>().0[def.name].clone()
}

fn add_panel(def: AddonPanelDef, cx: &mut App) {
    let name = def.name;
    let def: &'static AddonPanelDef = {
        let mut panels = PANELS.write().unwrap();
        let same = |known: &&'static AddonPanelDef| known.title == def.title && known.icon == def.icon && known.on == def.on && known.place == def.place;
        match panels.iter().position(|known| known.name == name) {
            Some(index) if same(&panels[index]) => panels[index],
            // The title or the icon changed, or it was only a name: the panel stays the same.
            Some(index) => {
                panels[index] = Box::leak(Box::new(def));
                panels[index]
            }
            None => {
                panels.push(Box::leak(Box::new(def)));
                panels[panels.len() - 1]
            }
        }
    };
    if !cx.default_global::<PanelEntities>().0.contains_key(name) {
        let spot = Spot { addon: def.addon.to_owned(), panel: def.panel.to_owned(), document: None };
        let panel = cx.new(|cx| AddonPanel::new(spot, Some(name), cx));
        cx.global_mut::<PanelEntities>().0.insert(name, panel);
        gpui_component::dock::register_panel(cx, name, move |_, _, cx| {
            gpui_component::dock::panel_handle(cx.global::<PanelEntities>().0[name].clone())
        });
    }
}

/// The definition in force of a panel of the dock.
pub fn panel_def(name: &str) -> Option<&'static AddonPanelDef> {
    PANELS.read().unwrap().iter().copied().find(|def| def.name == name)
}

/// A saved layout names a panel: if it is of an add-on that is not there, or is off, it still
/// has its place.
pub fn keep_place(name: &str, cx: &mut App) {
    let Some((addon, panel)) = name.split_once('/') else { return };
    if oxide_protocol::addon::is_addon_id(addon) && panel_def(name).is_none() {
        let title = keep(&crate::ui::pretty_name(panel));
        add_panel(AddonPanelDef { name: keep(name), title, icon: "add-on", addon: keep(addon), panel: keep(panel), place: Place::Right, on: false }, cx);
    }
}

// ---- Starting ------------------------------------------------------------------

pub fn init(cx: &mut App) {
    let (events, receiver) = channel();
    let store = Store::of_user().ok();
    if let Some(store) = store.clone() {
        std::thread::spawn(move || store.clean());
    }
    let hub = cx.new(|_| Addons {
        store,
        stamp: None,
        list: Vec::new(),
        words: HashMap::new(),
        running: HashMap::new(),
        stopped: HashMap::new(),
        halted: HashSet::new(),
        logs: HashMap::new(),
        views: HashMap::new(),
        tasks: Vec::new(),
        fetches: HashMap::new(),
        updates: HashMap::new(),
        looking: HashSet::new(),
        later: HashMap::new(),
        told: HashMap::new(),
        gestures: Gestures::default(),
        on_screen: HashSet::new(),
        next: 1,
        events,
        selection: Vec::new(),
        project: None,
    });
    cx.set_global(GlobalAddons(hub.clone()));
    cx.default_global::<PanelEntities>();
    refresh(cx);
    cx.observe(&Session::global(cx), |session, cx| {
        let selection = session.read(cx).selection.clone();
        let hub = global(cx);
        if hub.read(cx).selection != selection {
            hub.update(cx, |hub, _| {
                hub.selection = selection.clone();
                hub.tell_all(methods::SELECTION_CHANGED, json!(selection));
            });
        }
    })
    .detach();
    // At once: a command that comes just after must not work in the project of before.
    cx.observe(&ProjectState::global(cx), |_, cx| follow_project(cx)).detach();
    cx.on_app_quit(|cx| {
        // They are asked to end, all together, and do not hold the editor back for long.
        let running: Vec<Running> = global(cx).update(cx, |hub, _| hub.running.drain().map(|(_, running)| running).collect());
        let closing: Vec<_> = running.into_iter().map(|running| std::thread::spawn(move || running.program.close(Duration::from_millis(700)))).collect();
        for closing in closing {
            let _ = closing.join();
        }
        async {}
    })
    .detach();
    pump(receiver, cx);
}

pub fn global(cx: &App) -> Entity<Addons> {
    cx.global::<GlobalAddons>().0.clone()
}

/// On the thread of the interface: what the add-ons say, and what happens with time.
fn pump(receiver: Receiver<(String, u64, Event)>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut looked = Instant::now();
        loop {
            let busy = cx.update(|cx| {
                let hub = global(cx).read(cx);
                !hub.running.is_empty() || !hub.fetches.is_empty()
            });
            cx.background_executor().timer(if busy { TICK } else { IDLE }).await;
            // A program that talks without end does not stop the interface.
            let until = Instant::now() + Duration::from_millis(10);
            while let Ok((addon, generation, event)) = receiver.try_recv() {
                cx.update(|cx| heard(&addon, generation, event, cx));
                if Instant::now() > until {
                    break;
                }
            }
            let look = looked.elapsed() > LOOK;
            if look {
                looked = Instant::now();
            }
            cx.update(|cx| {
                if look {
                    follow_disk(cx);
                }
                tick(cx);
            });
        }
    })
    .detach();
}

// ---- What is installed ---------------------------------------------------------

/// `addons.json` changed (the command line, another editor), or a package the user works on.
fn follow_disk(cx: &mut App) {
    document::follow_disk(cx);
    let hub = global(cx);
    let (changed, rebuilt) = {
        let hub = hub.read(cx);
        let Some(store) = &hub.store else { return };
        let linked = hub.list.iter().filter(|addon| addon.is_linked());
        // The manifest is small: it is read again only for those the user works on.
        let changed = store.stamp() != hub.stamp || linked.clone().any(|addon| store.get(&addon.id).is_ok_and(|now| now.manifest != addon.manifest));
        // Once it has been still for a moment: the linker writes it in pieces.
        let rebuilt: Vec<String> = linked
            .filter(|addon| {
                let Some(running) = hub.running.get(&addon.id) else { return false };
                let now = built(addon);
                now.is_some() && now != running.built && now.is_some_and(|now| now.elapsed().is_ok_and(|still| still > LOOK))
            })
            .map(|addon| addon.id.clone())
            .collect();
        (changed, rebuilt)
    };
    if changed {
        refresh(cx);
    }
    for addon in rebuilt {
        log(&addon, Level::Info, &tr("the program was built again: it starts again"), cx);
        restart(&addon, cx);
    }
}

/// Another project was opened: those that run hear of it.
fn follow_project(cx: &mut App) {
    let hub = global(cx);
    let project = ProjectState::global(cx).read(cx).root().map(PathBuf::from);
    if project == hub.read(cx).project {
        return;
    }
    hub.update(cx, |hub, _| hub.project = project);
    let ids: Vec<String> = hub.read(cx).running.keys().cloned().collect();
    for id in ids {
        let paths = open_paths(&id, cx);
        hub.update(cx, |hub, _| hub.tell(&id, methods::PROJECT_CHANGED, json!(paths)));
    }
}

/// Reads again what is installed, and brings everything in line with it.
pub fn refresh(cx: &mut App) {
    let hub = global(cx);
    let Some(store) = hub.read(cx).store.clone() else { return };
    let stamp = store.stamp();
    let list = match store.list() {
        Ok(list) => list,
        Err(error) => {
            hub.update(cx, |hub, _| hub.stamp = stamp);
            return log_editor(Level::Error, format!("{error:#}"), cx);
        }
    };
    let before = hub.update(cx, |hub, _| {
        hub.stamp = stamp;
        std::mem::replace(&mut hub.list, list.clone())
    });
    let language = crate::settings::Settings::global(cx).language.clone();
    let words = list.iter().filter_map(|addon| Some((addon.id.clone(), read_words(addon, &language)?))).collect();
    hub.update(cx, |hub, _| {
        hub.words = words;
        // Turned off, or removed: when it is back it is as new.
        hub.halted.retain(|id| list.iter().any(|addon| addon.id == *id && addon.active().is_some()));
    });
    read_icons(&list);
    register(&list, cx);
    document::register_types(cx);
    for addon in &list {
        let old = before.iter().find(|old| old.id == addon.id);
        if let Err(error) = &addon.manifest
            && old.is_none_or(|old| old.manifest != addon.manifest)
        {
            log(&addon.id, Level::Error, error, cx);
        }
        let Some(old) = old.filter(|_| hub.read(cx).running.contains_key(&addon.id)) else { continue };
        if addon.active().is_none() {
            stop(&addon.id, cx);
        } else if old.folder != addon.folder || old.manifest != addon.manifest {
            restart(&addon.id, cx);
        } else {
            if old.settings() != addon.settings() {
                hub.update(cx, |hub, _| hub.tell(&addon.id, methods::SETTINGS_CHANGED, Value::Object(addon.settings())));
            }
            if old.entry.downloads != addon.entry.downloads {
                downloads_changed(&addon.id, cx);
            }
        }
    }
    let gone: Vec<String> = hub.read(cx).running.keys().filter(|id| !list.iter().any(|addon| addon.id == **id)).cloned().collect();
    for id in gone {
        stop(&id, cx);
    }
    let gone: HashSet<String> = hub.read(cx).fetches.keys().map(|(id, _)| id.clone()).filter(|id| !list.iter().any(|addon| addon.id == *id)).collect();
    for id in gone {
        drop_downloads(&id, cx);
    }
    // The panels on the screen of one that was just turned on.
    let waiting: HashSet<String> = hub.read(cx).on_screen.iter().map(|spot| spot.addon.clone()).collect();
    for addon in waiting {
        if hub.read(cx).health(&addon) == Health::Idle {
            start(&addon, cx);
        }
    }
    hub.update(cx, |_, cx| cx.notify());
    cx.refresh_windows();
}

fn read_words(addon: &Addon, language: &str) -> Option<HashMap<String, String>> {
    serde_json::from_str(&addon.text(&format!("locales/{language}.json")).ok()?).ok()
}

fn read_icons(list: &[Addon]) {
    let mut icons = HashMap::new();
    for addon in list {
        for file in std::fs::read_dir(addon.folder.join("icons")).into_iter().flatten().flatten() {
            let path = file.path();
            if path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
                && let (Some(name), Ok(bytes)) = (path.file_stem(), std::fs::read(&path))
                && bytes.len() < 256 * 1024
            {
                icons.insert(format!("{ICON_PREFIX}{}@{}", addon.id, name.to_string_lossy()), bytes);
            }
        }
    }
    *ICONS.write().unwrap() = Some(icons);
}

/// The commands, the panels and the types of document of the add-ons that are on.
fn register(list: &[Addon], cx: &mut App) {
    let hub = global(cx);
    let mut commands = Vec::new();
    let mut defs = Vec::new();
    for addon in list {
        let Some(manifest) = addon.active() else { continue };
        let word = |text: &str| keep(&hub.read(cx).word(&addon.id, text));
        let icon = |own: &str| icon_name(&addon.id, if own.is_empty() { &manifest.icon } else { own });
        for command in &manifest.commands {
            let menus: Vec<&'static str> = command.menu.iter().map(|menu| keep(menu)).collect();
            commands.push((
                keep(&format!("{}.{}", addon.id, command.id)),
                word(&command.label),
                word(&manifest.name),
                command.key.as_deref().filter(|key| crate::actions::is_valid_keystroke(key)).map(keep),
                AddonAct { icon: icon(&command.icon), tooltip: word(&command.tooltip), menus: menus.leak() },
            ));
        }
        for panel in &manifest.panels {
            defs.push(AddonPanelDef {
                name: keep(&format!("{}/{}", addon.id, panel.id)),
                title: word(&panel.title),
                icon: icon(&panel.icon),
                addon: keep(&addon.id),
                panel: keep(&panel.id),
                place: panel.place,
                on: true,
            });
        }
    }
    // Those that are not there any more stay as names: they may be in the layout.
    let gone: Vec<_> = panel_defs().into_iter().filter(|old| old.on && !defs.iter().any(|def| def.name == old.name)).collect();
    defs.extend(gone.into_iter().map(|old| AddonPanelDef { on: false, ..*old }));
    for def in defs {
        add_panel(def, cx);
    }
    let same = |known: &'static CommandDef, new: &(&'static str, &'static str, &'static str, Option<&'static str>, AddonAct)| {
        let act = known.addon();
        (known.id, known.label, known.category, known.default_key) == (new.0, new.1, new.2, new.3)
            && act.is_some_and(|act| (act.icon, act.tooltip, act.menus) == (new.4.icon, new.4.tooltip, new.4.menus))
    };
    let known = crate::actions::addon_commands();
    if known.len() == commands.len() && known.iter().zip(&commands).all(|(known, new)| same(known, new)) {
        return;
    }
    let commands = commands.into_iter().map(|(id, label, category, default_key, act)| {
        let command: &'static CommandDef = Box::leak(Box::new(CommandDef { id, label, category, default_key, action: Act::Addon(act) }));
        command
    });
    crate::actions::set_addon_commands(commands.collect(), cx);
}

/// The commands of the add-ons for the menu of a file of Content.
pub fn commands_for(path: &str) -> Vec<&'static CommandDef> {
    let kind = oxide_project::AssetKind::from_path(path).map(crate::project::kind_key);
    let own = oxide_protocol::addon::document_type(path);
    let fits = |menu: &str| menu.strip_prefix("content:").is_some_and(|wanted| wanted == "*" || Some(wanted) == kind || Some(wanted) == own);
    crate::actions::addon_commands().into_iter().filter(|command| command.addon().is_some_and(|act| act.menus.iter().any(|menu| fits(menu)))).collect()
}

/// The arguments of a command of an add-on, for `command.list`.
pub fn command_args(id: &str, cx: &App) -> Option<Value> {
    let (_, manifest, command) = global(cx).read(cx).find_command(id)?;
    let command = manifest.command(&command)?;
    Some(json!({ "tooltip": command.tooltip, "arguments": command.args }))
}

// ---- Log -----------------------------------------------------------------------

fn log_editor(level: Level, text: String, cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| {
        session.log.editor(level, text);
        cx.notify();
    });
}

/// A line of an add-on: in the Output Log with its name, and in its own list.
pub fn log(addon: &str, level: Level, text: &str, cx: &mut App) {
    let name = global(cx).update(cx, |hub, _| {
        let lines = hub.logs.entry(addon.to_owned()).or_default();
        if lines.len() == LOG_LINES {
            lines.pop_front();
        }
        lines.push_back(text.to_owned());
        hub.name(addon)
    });
    log_editor(level, format!("[{name}] {text}"), cx);
}

// ---- Newer versions ------------------------------------------------------------

/// What the address for the updates is asked for: not for a folder that the user works on.
fn looks_for_updates(addon: &Addon) -> Option<&Manifest> {
    addon.manifest.as_ref().ok().filter(|manifest| manifest.update.is_some() && !addon.is_linked())
}

/// It was found for the version that was there then: this may be another one.
fn is_update(release: &Release, addon: &Addon) -> bool {
    looks_for_updates(addon).is_some_and(|manifest| release.updates(&manifest.version))
}

/// Reads the addresses that announce the versions of the installed add-ons. A server that does
/// not answer is not worth a word: the next time will do.
pub fn look_for_updates(cx: &mut App) {
    let hub = global(cx);
    let manifests: Vec<Manifest> = hub.read(cx).list.iter().filter_map(looks_for_updates).cloned().collect();
    for manifest in manifests {
        let id = manifest.id.clone();
        if !hub.update(cx, |hub, _| hub.looking.insert(id.clone())) {
            continue;
        }
        cx.spawn(async move |cx| {
            let found = cx.background_executor().spawn(async move { find_update(&manifest) }).await;
            cx.update(|cx| {
                let wrong = global(cx).update(cx, |hub, cx| {
                    hub.looking.remove(&id);
                    cx.notify();
                    match found {
                        Ok(Some(release)) => drop(hub.updates.insert(id.clone(), release)),
                        Ok(None) => drop(hub.updates.remove(&id)),
                        Err(error) => return (!error.is::<ureq::Error>()).then(|| format!("{error:#}")),
                    }
                    None
                });
                if let Some(wrong) = wrong {
                    log(&id, Level::Warn, &trf("cannot look for a newer version: {error}", &[("error", &wrong)]), cx);
                }
            });
        })
        .detach();
    }
}

// ---- The program ---------------------------------------------------------------

/// The open project for an add-on, with the folder for its temporary files, which is made.
fn open_paths(addon: &str, cx: &App) -> Option<ProjectPaths> {
    let state = ProjectState::global(cx).read(cx);
    let open = state.current.as_ref()?;
    let text = |path: PathBuf| path.to_string_lossy().replace('\\', "/");
    let root = text(open.project.root.clone());
    let temp = format!("{root}/.oxide/addons/{addon}");
    std::fs::create_dir_all(&temp).ok();
    Some(ProjectPaths { name: open.project.name().to_owned(), content: text(open.content_dir()), root, temp })
}

/// Starts an add-on that is on and does not run.
pub fn start(id: &str, cx: &mut App) {
    if let Err(error) = try_start(id, cx) {
        let text = format!("{error:#}");
        log(id, Level::Error, &text, cx);
        global(cx).update(cx, |hub, cx| {
            hub.stopped.insert(id.to_owned(), text);
            cx.notify();
        });
        cx.refresh_windows();
    }
}

fn try_start(id: &str, cx: &mut App) -> Result<()> {
    let hub = global(cx);
    if hub.read(cx).running.contains_key(id) {
        return Ok(());
    }
    let addon = hub.read(cx).addon(id).cloned().with_context(|| format!("the add-on \"{id}\" is not installed"))?;
    addon.manifest.as_ref().map_err(|error| anyhow!("{error}"))?;
    if !addon.entry.enabled {
        bail!("{} is off", addon.name());
    }
    let project = open_paths(id, cx);
    let language = crate::settings::Settings::global(cx).language.clone();
    let (generation, events) = hub.update(cx, |hub, _| {
        hub.stopped.remove(id);
        hub.halted.remove(id);
        hub.next += 1;
        (hub.next, hub.events.clone())
    });
    let own = id.to_owned();
    let program = Program::start(&addon, move |event| {
        let _ = events.send((own.clone(), generation, event));
    })?;
    log(id, Level::Info, &trf("started (process {pid})", &[("pid", &program.pid())]), cx);
    let downloads = hub.read(cx).downloads(id);
    hub.update(cx, |hub, cx| {
        let store = hub.store.as_ref().expect("the add-on came from it");
        let data = store.data_folder(id);
        std::fs::create_dir_all(&data).ok();
        let hello = Hello {
            api: API,
            build: crate::help::build_number().unwrap_or_default().to_owned(),
            language,
            project,
            package: addon.folder.to_string_lossy().replace('\\', "/"),
            data: data.to_string_lossy().replace('\\', "/"),
            settings: addon.settings(),
            downloads,
        };
        let now = Instant::now();
        hub.running.insert(
            id.to_owned(),
            Running { program, generation, since: now, ready: false, asked: HashMap::new(), pinged: now, built: built(&addon), shown: HashSet::new() },
        );
        hub.ask(id, Asked::Hello, methods::HELLO, json!(hello));
        if !hub.selection.is_empty() {
            hub.tell(id, methods::SELECTION_CHANGED, json!(hub.selection));
        }
        cx.notify();
    });
    // What is on the screen already.
    document::open_again(id, cx);
    let shown: Vec<Spot> = hub.read(cx).on_screen.iter().filter(|spot| spot.addon == id).cloned().collect();
    for spot in shown {
        hub.update(cx, |hub, _| hub.tell_shown(&spot));
    }
    cx.refresh_windows();
    Ok(())
}

/// Stops the program; the add-on stays on, and starts again when it is needed.
pub fn stop(id: &str, cx: &mut App) {
    let hub = global(cx);
    let running = hub.update(cx, |hub, cx| {
        hub.stopped.remove(id);
        hub.views.retain(|spot, _| spot.addon != id);
        cx.notify();
        hub.running.remove(id)
    });
    if let Some(running) = running {
        std::thread::spawn(move || running.program.close(Duration::from_secs(3)));
        end_tasks(id, TaskState::Canceled, None, cx);
        log(id, Level::Info, &tr("stopped"), cx);
    }
    cx.refresh_windows();
}

/// Stops it for the user: its panels do not start it again, only their button does, or
/// something else of it that is asked for, such as a command.
pub fn halt(id: &str, cx: &mut App) {
    global(cx).update(cx, |hub, _| hub.halted.insert(id.to_owned()));
    stop(id, cx);
}

pub fn restart(id: &str, cx: &mut App) {
    stop(id, cx);
    start(id, cx);
}

/// What an add-on said.
fn heard(id: &str, generation: u64, event: Event, cx: &mut App) {
    let hub = global(cx);
    if hub.read(cx).running.get(id).is_none_or(|running| running.generation != generation) {
        // The last words of one that was stopped.
        return;
    }
    match event {
        Event::Log(line) => {
            let level = crate::log::parse_level(&line).unwrap_or(Level::Info);
            log(id, level, &line, cx);
        }
        Event::Wrong(text) => log(id, Level::Warn, &text, cx),
        Event::Ended(code) => ended(id, code, cx),
        Event::Message(message) if message.method.is_some() => asked(id, message, cx),
        Event::Message(message) => answered(id, message, cx),
    }
}

fn ended(id: &str, code: Option<i32>, cx: &mut App) {
    let hub = global(cx);
    let told = match code {
        Some(code) => trf("ended by itself (code {code})", &[("code", &code)]),
        None => tr("ended by itself").to_string(),
    };
    log(id, Level::Error, &told, cx);
    hub.update(cx, |hub, cx| {
        hub.running.remove(id);
        hub.views.retain(|spot, _| spot.addon != id);
        let last: Vec<String> = hub.logs.get(id).into_iter().flatten().rev().take(9).cloned().collect();
        hub.stopped.insert(id.to_owned(), last.into_iter().rev().collect::<Vec<_>>().join("\n"));
        cx.notify();
    });
    end_tasks(id, TaskState::Failed, Some(told), cx);
    cx.refresh_windows();
}

/// The answer to something the editor asked for.
fn answered(id: &str, message: Message, cx: &mut App) {
    let hub = global(cx);
    let asked = hub.update(cx, |hub, _| hub.running.get_mut(id).and_then(|running| running.asked.remove(&message.id?)));
    let Some((asked, _)) = asked else { return };
    let result = match message.error {
        Some(error) => Err(error.message),
        None => Ok(message.result.unwrap_or_default()),
    };
    match asked {
        Asked::Ping => {}
        Asked::Hello => match result {
            Ok(_) => {
                hub.update(cx, |hub, cx| {
                    if let Some(running) = hub.running.get_mut(id) {
                        running.ready = true;
                    }
                    cx.notify();
                });
                cx.refresh_windows();
            }
            Err(error) => {
                stop(id, cx);
                log(id, Level::Error, &error, cx);
                hub.update(cx, |hub, _| hub.stopped.insert(id.to_owned(), error));
            }
        },
        Asked::Command { task } => {
            let goes_on = result.as_ref().is_ok_and(|result| result.as_object().is_some_and(|object| object.len() == 1 && object.get("task") == Some(&json!(task))));
            if goes_on {
                hub.update(cx, |hub, _| hub.shown_task(task));
            } else {
                end_task(task, if result.is_ok() { TaskState::Done } else { TaskState::Failed }, result, cx);
            }
        }
    }
}

/// Something an add-on asks for, or tells.
fn asked(id: &str, message: Message, cx: &mut App) {
    let method = message.method.clone().unwrap_or_default();
    let params = message.params.clone().unwrap_or_default();
    let number = message.id;
    if method == methods::DIALOG_OPEN {
        let answer = answerer(id, number, cx);
        return window::dialog(id, params, answer, cx);
    }
    if let Some(result) = own_method(id, &method, &params, cx) {
        return answer(id, number, &method, result, cx);
    }
    // The rest is the control API of the editor.
    use crate::control::Step;
    match crate::control::dispatch(&method, params, cx) {
        Err(error) => answer(id, number, &method, Err(error), cx),
        Ok(Step::Done(value)) => answer(id, number, &method, Ok(value), cx),
        Ok(Step::Offload { work, after }) => {
            let id = id.to_owned();
            cx.spawn(async move |cx| {
                let result = cx.background_executor().spawn(async move { work() }).await;
                cx.update(|cx| {
                    if let (Ok(value), Some(after)) = (&result, after) {
                        after(value, cx);
                    }
                    answer(&id, number, &method, result, cx);
                });
            })
            .detach();
        }
        Ok(Step::Finish { work, finish }) => {
            let id = id.to_owned();
            cx.spawn(async move |cx| {
                let result = cx.background_executor().spawn(async move { work() }).await;
                cx.update(|cx| {
                    let result = result.and_then(|value| finish(value, cx));
                    answer(&id, number, &method, result, cx);
                });
            })
            .detach();
        }
    }
}

fn answer(id: &str, number: Option<u64>, method: &str, result: Result<Value>, cx: &mut App) {
    match number {
        Some(number) => global(cx).update(cx, |hub, _| hub.send(id, &Message::answer(number, result.map_err(|error| format!("{error:#}"))))),
        // Nobody waits for it: a mistake would go unseen.
        None => {
            if let Err(error) = result {
                log(id, Level::Warn, &format!("{method}: {error:#}"), cx);
            }
        }
    }
}

/// Answers later. If the add-on started again in the meantime, nobody is waiting.
fn answerer(id: &str, number: Option<u64>, cx: &App) -> impl FnOnce(Result<Value>, &mut App) + 'static + use<> {
    let id = id.to_owned();
    let generation = global(cx).read(cx).running.get(&id).map(|running| running.generation);
    move |result, cx| {
        let same = global(cx).read(cx).running.get(&id).map(|running| running.generation) == generation;
        if same && number.is_some() {
            answer(&id, number, "", result, cx);
        }
    }
}

/// The methods that only add-ons have.
fn own_method(id: &str, method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    let result = match method {
        methods::PANEL_SET => set_view(id, params, cx),
        methods::DOCUMENT_EDIT => document::edit(id, params, cx),
        methods::TASK_UPDATE => update_task(id, params, cx),
        methods::TASK_DONE => own_task(id, params, cx).map(|task| {
            end_task(task, TaskState::Done, Ok(params.get("result").cloned().unwrap_or_default()), cx);
            Value::Null
        }),
        methods::TASK_FAILED => own_task(id, params, cx).map(|task| {
            let error = params.get("error").and_then(Value::as_str).unwrap_or_default().to_owned();
            let state = if error == oxide_protocol::addon::CANCELED { TaskState::Canceled } else { TaskState::Failed };
            end_task(task, state, Err(error), cx);
            Value::Null
        }),
        methods::DOWNLOADS_NEED => {
            let download = params.get("id").and_then(Value::as_str).context("`id` is missing");
            download.and_then(|download| window::need_download(id, download, cx)).map(|()| Value::Null)
        }
        methods::LOG => {
            let level = match params.get("level").and_then(Value::as_str) {
                Some("error") => Level::Error,
                Some("warn") => Level::Warn,
                _ => Level::Info,
            };
            log(id, level, params.get("text").and_then(Value::as_str).unwrap_or_default(), cx);
            Ok(Value::Null)
        }
        _ => return None,
    };
    Some(result)
}

fn set_view(id: &str, params: &Value, cx: &mut App) -> Result<Value> {
    let set: PanelSet = serde_json::from_value(params.clone())?;
    let hub = global(cx);
    let spot = Spot { addon: id.to_owned(), panel: set.panel, document: set.document };
    let (known, words) = {
        let hub = hub.read(cx);
        let manifest = hub.addon(id).and_then(Addon::active).context("it is off")?;
        let known = match &spot.document {
            None => manifest.panel(&spot.panel).is_some(),
            Some(document) => document_kind(document).and_then(|kind| manifest.asset(kind)).is_some_and(|asset| asset.panels.iter().any(|panel| panel.id == spot.panel)),
        };
        (known, hub.words.get(id).cloned())
    };
    if !known {
        bail!("the manifest has no panel \"{}\"{}", spot.panel, spot.document.as_ref().map(|document| format!(" for {document}")).unwrap_or_default());
    }
    let mut view = set.view;
    if let Some(words) = words {
        translate(&mut view, &words);
    }
    let view = Element::read(&view).map_err(|error| anyhow!("the panel \"{}\": {error}", spot.panel))?;
    hub.update(cx, |hub, cx| {
        hub.views.insert(spot, Arc::new(view));
        cx.notify();
    });
    Ok(Value::Null)
}

fn document_kind(path: &str) -> Option<&str> {
    oxide_protocol::addon::document_type(path)
}

/// The texts of a view that the user reads, not those he writes.
fn translate(view: &mut Value, words: &HashMap<String, String>) {
    match view {
        Value::Array(items) => items.iter_mut().for_each(|item| translate(item, words)),
        Value::Object(fields) => {
            for (name, value) in fields {
                match value {
                    Value::String(text) if matches!(name.as_str(), "label" | "title" | "text" | "tooltip" | "placeholder" | "empty" | "error" | "disabled") => {
                        if let Some(word) = words.get(text) {
                            text.clone_from(word);
                        }
                    }
                    _ => translate(value, words),
                }
            }
        }
        _ => {}
    }
}

// ---- Panels --------------------------------------------------------------------

/// A panel comes on the screen or leaves it.
pub fn on_screen(spot: &Spot, shown: bool, cx: &mut App) {
    let hub = global(cx);
    let changed = hub.update(cx, |hub, _| if shown { hub.on_screen.insert(spot.clone()) } else { hub.on_screen.remove(spot) });
    if !changed {
        return;
    }
    if !shown {
        hub.update(cx, |hub, _| {
            if let Some(running) = hub.running.get_mut(&spot.addon)
                && running.shown.remove(spot)
            {
                hub.tell(&spot.addon, methods::PANEL_HIDE, json!(PanelRef { panel: spot.panel.clone(), document: spot.document.clone() }));
            }
        });
        return;
    }
    match hub.read(cx).health(&spot.addon) {
        Health::Idle => start(&spot.addon, cx),
        _ => hub.update(cx, |hub, _| hub.tell_shown(spot)),
    }
}

/// What is being typed in the panel `own` ends before an event of `spot`: they are of the same
/// window. A dialog is a window of its own, and keeps its values until it is accepted.
fn ends_typing(own: &Spot, spot: &Spot) -> bool {
    own.addon == spot.addon && own.document == spot.document && !own.panel.starts_with(window::DIALOG)
}

/// The user did something in a panel. While it is not `done` only the latest counts.
pub fn event(spot: &Spot, element: &str, event: &str, value: Value, done: bool, cx: &mut App) {
    if spot.panel.starts_with(window::DIALOG) {
        return window::dialog_event(spot, element, value, cx);
    }
    // The words left in a box belong to what is chosen now: they go before the event that may
    // choose something else.
    let panels: Vec<_> = cx.default_global::<MadePanels>().0.iter().filter_map(WeakEntity::upgrade).collect();
    for panel in panels {
        let own = panel.read(cx).spot.clone();
        if ends_typing(&own, spot) {
            let besides = (own == *spot).then_some(element);
            for (element, event, value, done) in AddonPanel::end_typing(&panel, besides, cx) {
                send_event(&own, &element, event, value, done, cx);
            }
        }
    }
    send_event(spot, element, event, value, done, cx);
}

fn send_event(spot: &Spot, element: &str, event: &str, value: Value, done: bool, cx: &mut App) {
    global(cx).update(cx, |hub, _| {
        let key = (spot.clone(), element.to_owned(), event.to_owned());
        let gesture = hub.gestures.number(&key, done);
        let event = PanelEvent { panel: spot.panel.clone(), document: spot.document.clone(), element: element.to_owned(), event: event.to_owned(), value, done, gesture };
        let early = !done && hub.told.get(&key).is_some_and(|told| told.elapsed() < EVENT_EVERY);
        if early {
            hub.later.insert(key, event);
            return;
        }
        // An older one must not come after this.
        hub.later.remove(&key);
        if done {
            hub.told.remove(&key);
        } else {
            hub.told.insert(key, Instant::now());
        }
        hub.tell(&spot.addon, methods::PANEL_EVENT, json!(event));
    });
}

// ---- Commands and tasks --------------------------------------------------------

/// What a command does when a person chooses it.
#[derive(Debug, PartialEq)]
enum Choice<'a> {
    Run,
    /// Its arguments are said in this panel.
    Panel(&'a str),
    /// They are missing, and there is no panel where to say them.
    Refused(String),
}

/// With no arguments it opens its panel also when none is required: the add-on may need one of
/// two, which the manifest cannot say.
fn choice<'a>(manifest: &'a Manifest, def: &'a oxide_protocol::addon::CommandDef, args: &Map<String, Value>) -> Choice<'a> {
    if let Some(panel) = &def.panel
        && args.is_empty()
        && !def.args.is_empty()
    {
        return Choice::Panel(panel);
    }
    match (def.arguments(args), def.panel.as_ref().or(manifest.panels.first().map(|panel| &panel.id))) {
        (Ok(_), _) => Choice::Run,
        (Err(_), Some(panel)) => Choice::Panel(panel),
        (Err(error), None) => Choice::Refused(error),
    }
}

/// A command chosen by a person, from a menu, the palette or with its key.
pub fn run_from_menu(id: &str, args: Map<String, Value>, cx: &mut App) {
    let Some((addon, manifest, command)) = global(cx).read(cx).find_command(id) else { return };
    let Some(def) = manifest.command(&command) else { return };
    match choice(&manifest, def, &args) {
        Choice::Run => {
            if let Err(error) = run_command(id, args, None, cx) {
                Toast::error(def.label.clone()).text(format!("{error:#}")).show(cx);
            }
        }
        Choice::Panel(panel) => {
            if let Some(def) = panel_def(&format!("{addon}/{panel}"))
                && let Some(workspace) = Workspace::try_global(cx)
            {
                workspace.update(cx, |workspace, cx| workspace.show_panel(PanelKind::Addon(def), cx));
            }
        }
        Choice::Refused(error) => drop(Toast::warning(def.label.clone()).text(error).show(cx)),
    }
}

/// Runs a command of an add-on, and starts it if needed. `waiter` has the end of it. The
/// answer is the number of the task.
pub fn run_command(id: &str, args: Map<String, Value>, waiter: Option<Waiter>, cx: &mut App) -> Result<u64> {
    let hub = global(cx);
    let (addon, manifest, command) = hub.read(cx).find_command(id).with_context(|| format!("unknown command {id:?}; see command.list"))?;
    let def = manifest.command(&command).context("the command is gone")?;
    let args = def.arguments(&args).map_err(anyhow::Error::msg)?;
    try_start(&addon, cx)?;
    Ok(hub.update(cx, |hub, _| {
        let title = hub.word(&addon, &def.label);
        let by_hand = waiter.is_none();
        let task = hub.new_task(&addon, title, by_hand);
        if let (Some(waiter), Some(entry)) = (waiter, hub.tasks.last_mut()) {
            entry.waiters.push(waiter);
        }
        hub.ask(&addon, Asked::Command { task }, methods::COMMAND_RUN, json!(CommandRun { command, args, task }));
        task
    }))
}

fn own_task(id: &str, params: &Value, cx: &App) -> Result<u64> {
    let task = params.get("task").and_then(Value::as_u64).context("`task` is missing")?;
    let known = global(cx).read(cx).tasks.iter().any(|entry| entry.task.task == task && entry.task.addon == id);
    known.then_some(task).with_context(|| format!("there is no task {task}"))
}

fn update_task(id: &str, params: &Value, cx: &mut App) -> Result<Value> {
    let update: TaskUpdate = serde_json::from_value(params.clone())?;
    let hub = global(cx);
    let task = match update.task {
        Some(_) => own_task(id, params, cx)?,
        None => hub.update(cx, |hub, _| {
            let title = update.title.clone().unwrap_or_else(|| hub.name(id));
            let task = hub.new_task(id, title, true);
            hub.shown_task(task);
            task
        }),
    };
    hub.update(cx, |hub, cx| {
        if let Some(entry) = hub.tasks.iter_mut().find(|entry| entry.task.task == task && entry.ended.is_none()) {
            entry.shown = true;
            if let Some(title) = update.title {
                entry.task.title = title;
            }
            entry.task.stage = update.stage.unwrap_or_default();
            entry.task.fraction = update.fraction.map(|fraction| fraction.clamp(0.0, 1.0));
            entry.task.left = update.left;
        }
        cx.notify();
    });
    Ok(json!({ "task": task }))
}

fn end_task(task: u64, state: TaskState, result: Result<Value, String>, cx: &mut App) {
    let hub = global(cx);
    let ended = hub.update(cx, |hub, cx| {
        let entry = hub.tasks.iter_mut().find(|entry| entry.task.task == task && entry.ended.is_none())?;
        entry.ended = Some(Instant::now());
        // Stopped by the user: that it then fails is not a mistake.
        entry.task.state = if entry.task.state == TaskState::Canceled && state != TaskState::Done { TaskState::Canceled } else { state };
        match &result {
            Ok(value) => entry.task.result = value.clone(),
            Err(error) => entry.task.error = Some(error.clone()),
        }
        for waiter in entry.waiters.drain(..) {
            let _ = waiter.try_send(result.clone());
        }
        let out = (entry.toast.take(), entry.task.clone(), entry.by_hand);
        let over = hub.tasks.iter().filter(|entry| entry.ended.is_some()).count();
        if over > OLD_TASKS
            && let Some(oldest) = hub.tasks.iter().position(|entry| entry.ended.is_some())
        {
            hub.tasks.remove(oldest);
        }
        cx.notify();
        Some(out)
    });
    let Some((toast, task, by_hand)) = ended else { return };
    if let Some(toast) = toast {
        Toasts::global(cx).update(cx, |toasts, cx| toasts.remove(toast, cx));
    }
    if let (TaskState::Failed, Some(error)) = (task.state, &task.error) {
        log(&task.addon, Level::Error, &format!("{}: {error}", task.title), cx);
        if by_hand {
            Toast::error(task.title.clone()).text(error.clone()).show_log().show(cx);
        }
    }
}

fn end_tasks(id: &str, state: TaskState, error: Option<String>, cx: &mut App) {
    let open: Vec<u64> = global(cx).read(cx).tasks.iter().filter(|entry| entry.task.addon == id && entry.ended.is_none()).map(|entry| entry.task.task).collect();
    for task in open {
        end_task(task, state, Err(error.clone().unwrap_or_else(|| tr("the add-on was stopped").to_string())), cx);
    }
}

pub fn cancel_task(task: u64, cx: &mut App) -> Result<()> {
    global(cx).update(cx, |hub, _| {
        let entry = hub.tasks.iter_mut().find(|entry| entry.task.task == task).with_context(|| format!("there is no task {task}"))?;
        if entry.ended.is_none() {
            entry.task.state = TaskState::Canceled;
            let addon = entry.task.addon.clone();
            hub.tell(&addon, methods::TASK_CANCEL, json!({ "task": task }));
        }
        Ok(())
    })
}

// ---- With time -----------------------------------------------------------------

fn tick(cx: &mut App) {
    let hub = global(cx);
    let mut silent = Vec::new();
    let mut toasts = Vec::new();
    hub.update(cx, |hub, cx| {
        let now = Instant::now();
        // What the hand is doing, once it is time.
        let due: Vec<_> = hub.later.keys().filter(|key| hub.told.get(*key).is_none_or(|told| told.elapsed() >= EVENT_EVERY)).cloned().collect();
        for key in due {
            if let Some(event) = hub.later.remove(&key) {
                hub.tell(&key.0.addon, methods::PANEL_EVENT, json!(event));
                hub.told.insert(key, now);
            }
        }
        // Is it there? Only while something of it is in view or awaited.
        let mut ping = Vec::new();
        for (id, running) in &mut hub.running {
            if !running.ready {
                if running.since.elapsed() > HELLO_PATIENCE {
                    silent.push(id.clone());
                }
            } else if running.asked.is_empty() && !running.shown.is_empty() && running.pinged.elapsed() > PING_EVERY {
                running.pinged = now;
                ping.push(id.clone());
            }
        }
        for id in ping {
            hub.ask(&id, Asked::Ping, methods::PING, Value::Null);
        }
        // Work that goes on while its add-on is out of sight.
        let in_view: HashSet<&str> = hub.on_screen.iter().map(|spot| spot.addon.as_str()).collect();
        for entry in hub.tasks.iter_mut().filter(|entry| entry.shown && entry.ended.is_none()) {
            let wanted = !in_view.contains(entry.task.addon.as_str()) && entry.task.state == TaskState::Running;
            if wanted || entry.toast.is_some() {
                toasts.push((entry.task.clone(), entry.toast, wanted));
            }
        }
        if hub.fetches.values().any(|fetch| fetch.is_going()) {
            cx.notify();
        }
    });
    for id in silent {
        stop(&id, cx);
        let text = trf("did not say hello in {seconds} seconds", &[("seconds", &HELLO_PATIENCE.as_secs())]);
        log(&id, Level::Error, &text, cx);
        hub.update(cx, |hub, _| hub.stopped.insert(id, text));
    }
    for (task, toast, wanted) in toasts {
        let toast = match (toast, wanted) {
            (Some(toast), false) => {
                Toasts::global(cx).update(cx, |toasts, cx| toasts.remove(toast, cx));
                None
            }
            (toast, _) => Some(show_task(&task, toast, cx)),
        };
        hub.update(cx, |hub, _| {
            if let Some(entry) = hub.tasks.iter_mut().find(|entry| entry.task.task == task.task) {
                entry.toast = toast;
            }
        });
    }
}

fn show_task(task: &Task, toast: Option<ToastId>, cx: &mut App) -> ToastId {
    let mut text = task.stage.clone();
    if let Some(left) = task.left.filter(|left| *left >= 1.0) {
        if !text.is_empty() {
            text.push_str(" · ");
        }
        text.push_str(&view::time_left(left));
    }
    let number = task.task;
    // Drawn again only when it says something else.
    let shown = (text.clone(), task.fraction.map(|fraction| (fraction * 200.0) as i32));
    thread_local!(static SHOWN: std::cell::RefCell<HashMap<u64, (String, Option<i32>)>> = Default::default());
    let same = SHOWN.with(|last| last.borrow_mut().insert(number, shown.clone()) == Some(shown));
    let new = Toast::info(task.title.clone()).text(text).progress(task.fraction).cancel(move |cx| {
        let _ = cancel_task(number, cx);
    });
    match toast {
        Some(id) if same => id,
        Some(id) => {
            new.replace(id, cx);
            id
        }
        None => new.show(cx),
    }
}

// ---- Downloads -----------------------------------------------------------------

/// Starts a download whose licences were accepted.
pub fn start_download(id: &str, download: &str, cx: &mut App) -> Result<()> {
    let hub = global(cx);
    let (store, addon) = {
        let hub = hub.read(cx);
        (hub.store.clone().context("no folder for the add-ons")?, hub.store.as_ref().context("no folder")?.get(id)?)
    };
    let def = addon.manifest.as_ref().map_err(|error| anyhow!("{error}"))?.downloads.iter().find(|def| def.id == download).cloned();
    let def = def.with_context(|| format!("the add-on has no download \"{download}\""))?;
    if !addon.licenses_to_accept(&def)?.is_empty() {
        bail!("the licences of \"{}\" were not accepted", def.name);
    }
    let key = (id.to_owned(), download.to_owned());
    if hub.read(cx).fetches.get(&key).is_some_and(|fetch| fetch.is_going()) {
        return Ok(());
    }
    let (sender, over) = channel();
    let fetch = Fetch::start(store, &addon, &def, move |_| {
        let _ = sender.send(());
    });
    hub.update(cx, |hub, cx| {
        hub.fetches.insert(key.clone(), fetch.clone());
        cx.notify();
    });
    downloads_changed(id, cx);
    cx.spawn(async move |cx| {
        while matches!(over.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
            cx.background_executor().timer(Duration::from_millis(100)).await;
        }
        cx.update(|cx| {
            // Its add-on was removed in the meantime.
            if !global(cx).read(cx).fetches.get(&key).is_some_and(|own| Arc::ptr_eq(own, &fetch)) {
                return;
            }
            let state = fetch.state();
            global(cx).update(cx, |hub, cx| {
                if state.state != DownloadStatus::Failed {
                    hub.fetches.remove(&key);
                }
                cx.notify();
            });
            match (state.state, state.error) {
                (DownloadStatus::Ready, _) => {
                    Toast::success(trf("{name} is ready", &[("name", &state.name)])).show(cx);
                }
                (DownloadStatus::Failed, error) => {
                    let error = error.unwrap_or_default();
                    log(&key.0, Level::Error, &format!("{}: {error}", state.name), cx);
                    Toast::error(trf("{name} did not come", &[("name", &state.name)])).text(error).show(cx);
                }
                _ => {}
            }
            refresh(cx);
            downloads_changed(&key.0, cx);
        });
    })
    .detach();
    Ok(())
}

pub fn pause_download(id: &str, download: &str, cx: &mut App) {
    if let Some(fetch) = global(cx).read(cx).fetches.get(&(id.to_owned(), download.to_owned())) {
        fetch.pause();
    }
}

/// A download that is not going is looked for again on the disk.
pub(super) fn forget_download(id: &str, download: &str, cx: &mut App) {
    let key = (id.to_owned(), download.to_owned());
    global(cx).update(cx, |hub, _| {
        if hub.fetches.get(&key).is_some_and(|fetch| !fetch.is_going()) {
            hub.fetches.remove(&key);
        }
    });
}

/// Stops the downloads of an add-on that goes away. Nothing more is said of them; they may take
/// a moment to end.
fn drop_downloads(id: &str, cx: &mut App) -> Vec<Arc<Fetch>> {
    let fetches: Vec<Arc<Fetch>> = global(cx).update(cx, |hub, _| hub.fetches.extract_if(|(addon, _), _| addon == id).map(|(_, fetch)| fetch).collect());
    for fetch in &fetches {
        fetch.pause();
    }
    fetches
}

fn downloads_changed(id: &str, cx: &mut App) {
    global(cx).update(cx, |hub, cx| {
        let downloads = hub.downloads(id);
        hub.tell(id, methods::DOWNLOADS_CHANGED, json!(downloads));
        cx.notify();
    });
}

// ---- The state -----------------------------------------------------------------

impl Addons {
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    pub fn list(&self) -> &[Addon] {
        &self.list
    }

    pub fn addon(&self, id: &str) -> Option<&Addon> {
        self.list.iter().find(|addon| addon.id == id)
    }

    /// The newer version that is there for an add-on, if the editor has looked and found one.
    pub fn update_of(&self, id: &str) -> Option<&str> {
        let release = self.updates.get(id).filter(|release| self.addon(id).is_some_and(|addon| is_update(release, addon)))?;
        Some(&release.version)
    }

    /// The add-ons that are on, with their manifest.
    pub fn active(&self) -> impl Iterator<Item = (&Addon, &Manifest)> {
        self.list.iter().filter_map(|addon| Some((addon, addon.active()?)))
    }

    pub fn name(&self, id: &str) -> String {
        self.addon(id).map_or(id, Addon::name).to_owned()
    }

    /// A text of an add-on, in the language of the editor.
    pub fn word(&self, id: &str, text: &str) -> String {
        self.words.get(id).and_then(|words| words.get(text)).map_or(text, String::as_str).to_owned()
    }

    pub fn log(&self, id: &str) -> impl Iterator<Item = &String> {
        self.logs.get(id).into_iter().flatten()
    }

    pub fn view(&self, spot: &Spot) -> Option<Arc<Element>> {
        self.views.get(spot).cloned()
    }

    pub fn views_of(&self, id: &str) -> impl Iterator<Item = &Spot> {
        self.views.keys().filter(move |spot| spot.addon == id)
    }

    pub fn tasks(&self) -> impl Iterator<Item = &Task> {
        self.tasks.iter().map(|entry| &entry.task)
    }

    /// The end of a task, in the channel; at once if it is over.
    pub fn wait_for(&mut self, task: u64, waiter: Waiter) -> Result<()> {
        let entry = self.tasks.iter_mut().find(|entry| entry.task.task == task).with_context(|| format!("there is no task {task}"))?;
        match (&entry.ended, &entry.task.error) {
            (None, _) => entry.waiters.push(waiter),
            (Some(_), Some(error)) => drop(waiter.try_send(Err(error.clone()))),
            (Some(_), None) => drop(waiter.try_send(Ok(entry.task.result.clone()))),
        }
        Ok(())
    }

    pub fn pid(&self, id: &str) -> Option<u32> {
        self.running.get(id).map(|running| running.program.pid())
    }

    pub fn health(&self, id: &str) -> Health {
        let Some(addon) = self.addon(id) else { return Health::Missing };
        if let Err(error) = &addon.manifest {
            return Health::Broken(error.clone());
        }
        if !addon.entry.enabled {
            return Health::Off;
        }
        if let Some(last) = self.stopped.get(id) {
            return Health::Stopped(last.clone());
        }
        if self.halted.contains(id) {
            return Health::Halted;
        }
        match self.running.get(id) {
            None => Health::Idle,
            Some(running) if !running.ready => Health::Starting,
            Some(running) if running.asked.values().any(|(_, since)| since.elapsed() > PATIENCE) => Health::NotAnswering,
            Some(_) => Health::Running,
        }
    }

    pub fn downloads(&self, id: &str) -> Vec<DownloadState> {
        let (Some(store), Some(addon)) = (&self.store, self.addon(id)) else { return Vec::new() };
        let Ok(manifest) = &addon.manifest else { return Vec::new() };
        let state = |def: &oxide_protocol::addon::DownloadDef| {
            let on_disk = || fetch::on_disk(store, addon, def);
            match self.fetches.get(&(id.to_owned(), def.id.clone())).map(|fetch| fetch.state()) {
                // Another editor may have brought it since.
                Some(state) if state.state == DownloadStatus::Failed => Some(on_disk()).filter(|now| now.state == DownloadStatus::Ready).unwrap_or(state),
                Some(state) => state,
                None => on_disk(),
            }
        };
        manifest.downloads.iter().map(state).collect()
    }

    /// The add-on, its manifest and the name in it of a command `<add-on>.<command>`.
    fn find_command(&self, id: &str) -> Option<(String, Manifest, String)> {
        self.active().find_map(|(addon, manifest)| {
            let command = id.strip_prefix(&addon.id)?.strip_prefix('.')?;
            manifest.command(command)?;
            Some((addon.id.clone(), manifest.clone(), command.to_owned()))
        })
    }

    fn new_task(&mut self, addon: &str, title: String, by_hand: bool) -> u64 {
        self.next += 1;
        let task = Task { task: self.next, addon: addon.to_owned(), title, ..Task::default() };
        self.tasks.push(TaskEntry { task, shown: false, waiters: Vec::new(), toast: None, ended: None, by_hand });
        self.next
    }

    fn shown_task(&mut self, task: u64) {
        if let Some(entry) = self.tasks.iter_mut().find(|entry| entry.task.task == task) {
            entry.shown = true;
        }
    }

    fn send(&mut self, id: &str, message: &Message) {
        if let Some(running) = self.running.get(id) {
            running.program.send(message);
        }
    }

    pub(crate) fn tell(&mut self, id: &str, method: &str, params: Value) {
        self.send(id, &Message::news(method, params));
    }

    fn tell_all(&mut self, method: &str, params: Value) {
        for running in self.running.values() {
            running.program.send(&Message::news(method, params.clone()));
        }
    }

    fn tell_shown(&mut self, spot: &Spot) {
        let new = self.running.get_mut(&spot.addon).is_some_and(|running| running.shown.insert(spot.clone()));
        if new {
            self.tell(&spot.addon, methods::PANEL_SHOW, json!(PanelRef { panel: spot.panel.clone(), document: spot.document.clone() }));
        }
    }

    fn ask(&mut self, id: &str, what: Asked, method: &str, params: Value) {
        self.next += 1;
        let number = self.next;
        if let Some(running) = self.running.get_mut(id) {
            running.asked.insert(number, (what, Instant::now()));
            running.program.send(&Message::request(number, method, params));
        }
    }

    pub(crate) fn tell_document(&mut self, id: &str, method: &str, document: DocumentText) {
        self.tell(id, method, json!(document));
    }

    fn put_view(&mut self, spot: Spot, view: Element) {
        self.views.insert(spot, Arc::new(view));
    }

    fn drop_view(&mut self, spot: &Spot) {
        self.views.remove(spot);
    }

    /// The place of a dialog, with what it shows.
    fn new_dialog(&mut self, id: &str, view: Element) -> Spot {
        self.next += 1;
        let spot = Spot { addon: id.to_owned(), panel: format!("{}{}", window::DIALOG, self.next), document: None };
        self.put_view(spot.clone(), view);
        spot
    }

    pub(crate) fn forget_document(&mut self, path: &str, cx: &mut Context<Self>) {
        self.views.retain(|spot, _| spot.document.as_deref() != Some(path));
        self.on_screen.retain(|spot| spot.document.as_deref() != Some(path));
        self.later.retain(|(spot, _, _), _| spot.document.as_deref() != Some(path));
        self.gestures.open.retain(|(spot, _, _), _| spot.document.as_deref() != Some(path));
        for running in self.running.values_mut() {
            running.shown.retain(|spot| spot.document.as_deref() != Some(path));
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_texts_that_are_read_are_translated() {
        let words = HashMap::from([("Walk".to_owned(), "Cammina".to_owned())]);
        let mut view = json!({ "type": "column", "children": [{ "type": "text_input", "id": "Walk", "label": "Walk", "value": "Walk" }] });
        translate(&mut view, &words);
        let field = &view["children"][0];
        assert_eq!((field["label"].as_str(), field["value"].as_str(), field["id"].as_str()), (Some("Cammina"), Some("Walk"), Some("Walk")));
    }

    #[test]
    fn a_gesture_has_one_number_up_to_its_end() {
        let on = |element: &str| (Spot { addon: "acme.sway".into(), panel: "p".into(), document: None }, element.to_owned(), "change".to_owned());
        let mut gestures = Gestures::default();
        let drag = [false, false, true].map(|done| gestures.number(&on("degrees"), done));
        assert_eq!(drag, [1, 1, 1]);
        assert_eq!(gestures.number(&on("degrees"), false), 2, "the next drag");
        assert_eq!(gestures.number(&on("label"), true), 3, "a click");
        assert_eq!(gestures.number(&on("degrees"), true), 2);
        assert!(gestures.open.is_empty());
    }

    fn manifest(value: Value) -> Manifest {
        let mut manifest = json!({ "id": "acme.sway", "name": "Sway", "version": "0.9.0", "api": API, "program": "a.exe" });
        manifest.as_object_mut().unwrap().extend(value.as_object().unwrap().clone());
        serde_json::from_value(manifest).unwrap()
    }

    #[test]
    fn a_command_without_its_arguments_opens_its_panel() {
        let manifest = manifest(json!({
            "panel": [{ "id": "first", "title": "First" }, { "id": "quick", "title": "Quick" }],
            "command": [
                { "id": "generate", "label": "Generate", "panel": "quick", "args": [{ "name": "prompt", "type": "string" }, { "name": "asset", "type": "asset" }] },
                { "id": "clean", "label": "Clean", "panel": "quick" },
                { "id": "tidy", "label": "Tidy", "args": [{ "name": "deep", "type": "bool" }] },
                { "id": "convert", "label": "Convert", "args": [{ "name": "to", "type": "string", "required": true }] },
            ],
        }));
        let chosen = |command: &str, args: Value| choice(&manifest, manifest.command(command).unwrap(), args.as_object().unwrap());
        assert_eq!(chosen("generate", json!({})), Choice::Panel("quick"), "none is required, and it still needs one");
        assert_eq!(chosen("generate", json!({ "asset": "a.oxanim" })), Choice::Run, "from the menu of a file");
        assert_eq!(chosen("clean", json!({})), Choice::Run, "there is nothing to say");
        assert_eq!(chosen("tidy", json!({})), Choice::Run, "it names no panel");
        assert_eq!(chosen("convert", json!({})), Choice::Panel("first"));
        let alone = Manifest { panels: Vec::new(), ..manifest.clone() };
        assert!(matches!(choice(&alone, alone.command("convert").unwrap(), &Map::new()), Choice::Refused(error) if error.contains("\"to\"")));
    }

    #[test]
    fn an_update_is_for_the_version_that_is_there_now() {
        let release = Release { id: "acme.sway".into(), version: "0.10.0".into(), api: API, file: "a.zip".into(), size: 1, sha256: String::new() };
        let addon = |value: Value| Addon { id: "acme.sway".into(), folder: PathBuf::new(), manifest: Ok(manifest(value)), entry: Default::default() };
        let address = "https://example.com/release.json";
        let old = addon(json!({ "update": address }));
        assert!(is_update(&release, &old));
        assert!(!is_update(&release, &addon(json!({ "update": address, "version": "0.10.0" }))), "it was installed");
        assert!(looks_for_updates(&addon(json!({}))).is_none(), "it says no address");
        let entry = oxide_addon_host::Entry { link: Some("C:/sway".into()), ..Default::default() };
        assert!(!is_update(&release, &Addon { entry, ..old }), "a folder that the user works on");
    }

    #[test]
    fn a_dialog_keeps_what_is_typed_in_it() {
        let spot = |panel: &str, document: Option<&str>| Spot { addon: "acme.sway".into(), panel: panel.into(), document: document.map(str::to_owned) };
        assert!(ends_typing(&spot("quick", None), &spot("quick", None)) && ends_typing(&spot("other", None), &spot("quick", None)));
        assert!(!ends_typing(&spot("controls", Some("a.sway.oxdoc")), &spot("quick", None)), "another window");
        assert!(!ends_typing(&spot(&format!("{}3", window::DIALOG), None), &spot("quick", None)));
    }

    #[test]
    fn a_text_is_kept_once() {
        assert!(std::ptr::eq(keep("the same"), keep(&"the same".to_owned())));
    }

    #[test]
    fn an_icon_nobody_has_is_the_one_of_the_addons() {
        assert_eq!(icon_name("acme.sway", "no such icon"), "add-on");
        assert_eq!(icon_name("acme.sway", "play"), "play");
    }
}
