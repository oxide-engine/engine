//! The editor of an actor: tree on the left, picture in the middle, Details on the right.
//!
//! The objects are entities of the game, asleep: every command goes to the game, and what
//! changed comes back as the text of the file, which is also an undo step. One request at a
//! time leaves from here, so that what is read is always after what was asked before.

use super::document::{Document, Step as Snapshot};
use super::gizmo::Change;
use super::view::View;
use crate::actor_tree::{self, Actions};
use crate::brp::{self, BrpClient};
use crate::context_menu::{self, ContextMenu};
use crate::i18n::{tr, trf};
use crate::panels::content_browser::DraggedAsset;
use crate::panels::{asset_document, details::DetailsPanel};
use crate::project::ProjectState;
use crate::session::{Session, SnapKind};
use crate::toasts::Toast;
use crate::workspace::Workspace;
use crate::{actions, icons, ui};
use anyhow::Result;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, MouseButton, MouseDownEvent, Pixels, Point, Render, RenderImage, ScrollHandle, SharedString, Subscription,
    Window, canvas, div, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::PopupMenu;
use oxide_axes::glam::Vec2;
use oxide_project::AssetKind;
use oxide_protocol::GizmoMode;
use oxide_protocol::actors::{ActorSession, ActorTree, ActorViewParams, ActorViewReply, MoveObjects, OpenActor, OpenedActor, SavedActor, methods};
use oxide_protocol::editing::{EntityId, EntityKind, SerializedEntities, SpawnAsset, SpawnEntities};
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Between two requests while something moves, when still, and with the game away.
const BUSY_INTERVAL: Duration = Duration::from_millis(12);
const INTERVAL: Duration = Duration::from_millis(100);
const RETRY: Duration = Duration::from_millis(400);
/// If the window has not been drawn for this long it asks for no more pictures.
const VISIBLE_FOR: Duration = Duration::from_millis(1500);
/// The objects have been still for this long: what changed is one undo step.
const SETTLED: Duration = Duration::from_millis(220);
const TREE_WIDTH: std::ops::RangeInclusive<f32> = 150. ..=520.;
const DETAILS_WIDTH: std::ops::RangeInclusive<f32> = 260. ..=720.;

/// What an actor can be made of, in the groups of the Add menu.
pub const ADD: &[&[EntityKind]] = &[
    &[EntityKind::Empty],
    &[EntityKind::Cube, EntityKind::Sphere, EntityKind::Plane, EntityKind::Cylinder, EntityKind::Capsule],
    &[EntityKind::PhysicsCube, EntityKind::PhysicsSphere],
    &[EntityKind::PointLight, EntityKind::SpotLight],
    &[EntityKind::Camera, EntityKind::Decal, EntityKind::AudioEmitter, EntityKind::ParticleEffect, EntityKind::GaussianSplat],
];

/// Asks the game something about the objects. The replies are what becomes selected.
type Call = Box<dyn FnOnce(&BrpClient) -> Result<Option<Vec<u64>>> + Send>;

/// Commands given when the objects are known.
type Ask = Box<dyn FnOnce(&mut ActorEditor, &mut Context<ActorEditor>) -> Result<()>>;

enum Command {
    Call { what: SharedString, call: Call },
    Undo,
    Redo,
    Revert,
    Save,
    /// The same objects made again: an actor inside changed.
    Reopen,
    /// Answers when everything before is done, with what the objects are.
    Report,
    Ask(Ask),
}

struct Queued {
    command: Command,
    done: Option<Sender<Result<()>>>,
}

/// The objects dragged in the tree.
#[derive(Clone)]
struct TreeDrag {
    entities: Vec<u64>,
    label: SharedString,
}

impl Render for TreeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().rounded(px(3.)).bg(rgb(ui::HEADER_BG)).text_color(rgb(ui::TEXT)).text_sm().child(self.label.clone())
    }
}

#[derive(Clone, Copy)]
enum Edge {
    Tree,
    Details,
}

pub struct ActorEditor {
    pub(super) focus: FocusHandle,
    pub doc: Document,
    pub tree: ActorTree,
    /// The main one last.
    pub selection: Vec<u64>,
    pub view: View,
    details: Entity<DetailsPanel>,
    /// The game that has the objects.
    game: Option<Arc<BrpClient>>,
    queue: VecDeque<Queued>,
    /// The objects are read before the next command that needs to know them.
    fresh: bool,
    /// What went wrong since the last [`Command::Ask`], for who asked.
    failed: Option<String>,
    /// The change of the objects read last, the last one seen, and when.
    revision: u64,
    seen: (u64, Instant),
    moving: Option<MoveObjects>,
    /// What to select once the objects are made again, by key.
    wanted: Option<Vec<String>>,
    /// The file as it was read or written here.
    disk: String,
    pub(super) error: Option<String>,
    /// A button of the mouse is down in this window.
    pub(super) pressed: bool,
    running: bool,
    last_render: Instant,
    menu: Option<ContextMenu>,
    renaming: Option<(u64, Entity<InputState>, Subscription)>,
    tree_scroll: ScrollHandle,
    tree_width: f32,
    details_width: f32,
    edge: Option<(Edge, Pixels, f32)>,
}

enum Step {
    Stop,
    Wait(Duration),
    Open(Arc<BrpClient>, OpenActor),
    Read(Arc<BrpClient>, String),
    Call(Arc<BrpClient>, SharedString, Call, Option<Sender<Result<()>>>),
    Move(Arc<BrpClient>, MoveObjects),
    View(Arc<BrpClient>, ActorViewParams, (String, u64)),
}

/// What came back from the game.
enum Reply {
    Opened(Arc<BrpClient>, Result<(OpenedActor, ActorTree)>),
    Read(Result<(SavedActor, ActorTree)>),
    Called(SharedString, Result<Option<Vec<u64>>>, Option<Sender<Result<()>>>),
    Moved,
    Seen(Result<(ActorViewReply, Option<Arc<RenderImage>>)>),
}

impl Focusable for ActorEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ActorEditor {
    pub fn new(path: &str, cx: &mut Context<Self>) -> Self {
        cx.observe(&Session::global(cx), |_, _, cx| cx.notify()).detach();
        // The file may change elsewhere (another program, Git, an instance's changes applied).
        cx.observe(&ProjectState::global(cx), |this, _, cx| this.follow_file(cx)).detach();
        let details = cx.new(|cx| DetailsPanel::of_entity(tr("Select an object of the actor."), cx));
        let mut editor = Self {
            focus: cx.focus_handle(),
            doc: Document::new(path),
            tree: ActorTree::default(),
            selection: Vec::new(),
            view: View::new(),
            details,
            game: None,
            queue: VecDeque::new(),
            fresh: false,
            failed: None,
            revision: 0,
            seen: (0, Instant::now()),
            moving: None,
            wanted: None,
            disk: String::new(),
            error: None,
            pressed: false,
            running: false,
            last_render: Instant::now(),
            menu: None,
            renaming: None,
            tree_scroll: ScrollHandle::new(),
            tree_width: 240.,
            details_width: 380.,
            edge: None,
        };
        editor.disk = editor.on_disk(cx).unwrap_or_default();
        editor
    }

    fn on_disk(&self, cx: &App) -> Option<String> {
        let file = ProjectState::global(cx).read(cx).current.as_ref()?.content_dir().join(&self.doc.path);
        std::fs::read_to_string(file).ok()
    }

    /// Someone else wrote the file: with nothing to save here, it is read again.
    fn follow_file(&mut self, cx: &mut Context<Self>) {
        if self.doc.is_dirty() {
            return;
        }
        let Some(text) = self.on_disk(cx).filter(|text| *text != self.disk && !text.trim().is_empty()) else { return };
        self.disk = text;
        self.wanted = Some(self.selected_keys());
        self.doc = Document::new(&self.doc.path);
        self.game = None;
        self.start(cx);
    }

    /// The game has the objects.
    pub fn is_open(&self, cx: &App) -> bool {
        let client = Session::global(cx).read(cx).client();
        matches!((&self.game, client), (Some(game), Some(client)) if Arc::ptr_eq(game, &client))
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The document closes.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        let path = self.doc.path.clone();
        Session::global(cx).update(cx, |session, _| session.undo.set_elsewhere(&path, HashSet::new()));
        if let Some(client) = self.game.take() {
            cx.background_executor().spawn(async move { client.call(methods::CLOSE, serde_json::to_value(ActorSession { session: path }).ok()) }).detach();
        }
    }

    // ----- the round of requests

    /// Makes sure that somebody asks.
    fn start(&mut self, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        self.running = true;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(step) = this.update(cx, |this, cx| this.next(cx)) else { return };
                let wait = match step {
                    Step::Stop => return,
                    Step::Wait(wait) => wait,
                    step => {
                        let asked = Instant::now();
                        let reply = cx.background_executor().spawn(async move { ask(step) }).await;
                        let Ok(interval) = this.update(cx, |this, cx| this.receive(reply, cx)) else { return };
                        interval.saturating_sub(asked.elapsed())
                    }
                };
                if !wait.is_zero() {
                    cx.background_executor().timer(wait).await;
                }
            }
        })
        .detach();
    }

    fn next(&mut self, cx: &mut Context<Self>) -> Step {
        let shown = Workspace::try_global(cx).is_some_and(|workspace| workspace.read(cx).shows_asset(&self.doc.path)) && self.last_render.elapsed() < VISIBLE_FOR;
        let waiting = !self.queue.is_empty() || self.moving.is_some() || (self.doc.text().is_some() && self.revision != self.seen.0);
        if !shown && !waiting {
            self.running = false;
            return Step::Stop;
        }
        // A draw now and then: it says the window is still visible.
        if shown && self.last_render.elapsed() > VISIBLE_FOR / 3 {
            cx.notify();
        }
        let Some(client) = Session::global(cx).read(cx).client() else {
            if self.game.take().is_some() {
                self.moving = None;
                cx.notify();
            }
            return Step::Wait(RETRY);
        };
        if !self.game.as_ref().is_some_and(|game| Arc::ptr_eq(game, &client)) {
            if self.error.is_some() && !waiting && self.seen.1.elapsed() < RETRY * 4 {
                return Step::Wait(RETRY);
            }
            let request = OpenActor { session: self.doc.path.clone(), path: self.doc.path.clone(), text: self.doc.text().map(str::to_owned) };
            return Step::Open(client, request);
        }
        if let Some(request) = self.moving.take() {
            return Step::Move(client, request);
        }
        match self.queue.front().map(|queued| &queued.command) {
            Some(Command::Call { .. }) => {
                let Some(Queued { command: Command::Call { what, call }, done }) = self.queue.pop_front() else { unreachable!() };
                self.fresh = false;
                return Step::Call(client, what, call, done);
            }
            // These want to know what the objects are now.
            Some(_) if !self.fresh => return Step::Read(client, self.doc.path.clone()),
            Some(_) => {
                let Queued { command, done } = self.queue.pop_front().expect("there is one");
                if let Command::Ask(ask) = command {
                    self.failed = None;
                    match (ask(self, cx), done) {
                        (Ok(()), done) => self.queue(Command::Report, done, cx),
                        (Err(error), Some(done)) => _ = done.send(Err(error)),
                        (Err(_), None) => {}
                    }
                    return Step::Wait(Duration::ZERO);
                }
                let result = self.run(command, cx);
                let again = result.as_ref().ok().cloned().flatten();
                if let Some(done) = done {
                    let _ = done.send(result.map(|_| ()));
                }
                return match again {
                    Some(text) => {
                        self.fresh = false;
                        Step::Open(client, OpenActor { session: self.doc.path.clone(), path: self.doc.path.clone(), text: Some(text) })
                    }
                    None => Step::Wait(Duration::ZERO),
                };
            }
            None => {}
        }
        if self.revision != self.seen.0 && !self.pressed && self.seen.1.elapsed() > SETTLED {
            return Step::Read(client, self.doc.path.clone());
        }
        if !shown {
            return Step::Wait(INTERVAL);
        }
        match self.view.params(&self.doc.path, &self.selection) {
            Some(params) => Step::View(client, params, self.view.known.clone()),
            None => Step::Wait(INTERVAL),
        }
    }

    /// A command that needs no game. The reply is a text to open.
    fn run(&mut self, command: Command, cx: &mut Context<Self>) -> Result<Option<String>> {
        let snapshot = |this: &mut Self, snapshot: Option<Snapshot>| {
            snapshot.map(|snapshot| {
                this.wanted = Some(snapshot.selection);
                snapshot.text
            })
        };
        let text = match command {
            Command::Undo => {
                let step = self.doc.undo();
                snapshot(self, step)
            }
            Command::Redo => {
                let step = self.doc.redo();
                snapshot(self, step)
            }
            Command::Revert if self.doc.is_dirty() => {
                let step = self.doc.revert();
                snapshot(self, step)
            }
            Command::Reopen => {
                self.wanted = Some(self.selected_keys());
                self.doc.text().map(str::to_owned)
            }
            Command::Save => {
                self.write(cx)?;
                None
            }
            Command::Report => match self.failed.take() {
                Some(error) => anyhow::bail!(error),
                None => None,
            },
            Command::Revert | Command::Ask(_) | Command::Call { .. } => None,
        };
        self.doc.sync_draft();
        cx.notify();
        Ok(text)
    }

    pub fn write(&mut self, cx: &mut Context<Self>) -> Result<()> {
        self.doc.sync_draft();
        if !self.doc.is_dirty() {
            return Ok(());
        }
        let text = self.doc.text().unwrap_or_default().to_owned();
        // The observer of the project must see it as ours.
        let before = std::mem::replace(&mut self.disk, text);
        if let Err(error) = asset_document::write_draft(&self.doc.path, cx) {
            self.disk = before;
            Toast::error(trf("Cannot save {path}", &[("path", &self.doc.path)])).text(format!("{error:#}")).show(cx);
            return Err(error);
        }
        self.doc.mark_saved();
        Ok(())
    }

    /// How long to wait before the next request.
    fn receive(&mut self, reply: Reply, cx: &mut Context<Self>) -> Duration {
        match reply {
            Reply::Opened(client, Ok((opened, tree))) => {
                if self.doc.text().is_none() {
                    self.doc.opened(opened.text);
                }
                self.game = Some(client);
                self.error = None;
                self.renaming = None;
                self.set_tree(tree, cx);
                if let Some(wanted) = self.wanted.take() {
                    self.selection = wanted.iter().filter_map(|key| self.tree.objects.iter().find(|object| object.key == *key)).map(|object| object.entity).collect();
                } else if self.selection.is_empty() {
                    self.selection = vec![self.tree.root];
                }
                self.selection_changed(cx);
                self.view.touch();
                Duration::ZERO
            }
            Reply::Opened(_, Err(error)) => {
                self.seen.1 = Instant::now();
                self.fail(error, cx);
                for queued in self.queue.drain(..) {
                    if let Some(done) = queued.done {
                        let _ = done.send(Err(anyhow::anyhow!(self.error.clone().unwrap_or_default())));
                    }
                }
                RETRY
            }
            Reply::Read(Ok((saved, tree))) => {
                self.fresh = true;
                self.revision = self.seen.0;
                self.set_tree(tree, cx);
                let keys = self.selected_keys();
                if self.doc.update(saved.text, keys) && !saved.skipped.is_empty() {
                    let names: Vec<&str> = saved.skipped.iter().map(|name| name.rsplit("::").next().unwrap_or(name)).collect();
                    Toast::info(trf("These components are not saved: {names}", &[("names", &names.join(", "))])).show(cx);
                }
                self.doc.sync_draft();
                self.details.update(cx, |details, cx| details.reload_pinned(cx));
                cx.notify();
                Duration::ZERO
            }
            Reply::Called(what, result, done) => {
                let done_with = match result {
                    Ok(selection) => {
                        if let Some(selection) = selection {
                            // The new objects are in the tree at the next reading.
                            self.selection = selection;
                            self.selection_changed(cx);
                        }
                        self.queue.push_front(Queued { command: Command::Report, done });
                        self.view.touch();
                        return Duration::ZERO;
                    }
                    Err(error) => {
                        Toast::error(trf("{what} failed", &[("what", &what)])).text(format!("{error:#}")).show(cx);
                        self.failed = Some(format!("{error:#}"));
                        Err(error)
                    }
                };
                if let Some(done) = done {
                    let _ = done.send(done_with);
                }
                Duration::ZERO
            }
            Reply::Moved => {
                self.fresh = false;
                Duration::ZERO
            }
            Reply::Read(Err(error)) => {
                // The game does not know this window: it started again, or the objects are gone.
                self.game = None;
                self.fail(error, cx);
                RETRY
            }
            Reply::Seen(Ok((reply, image))) => {
                if let Some(error) = &reply.error {
                    self.error = Some(error.clone());
                }
                if reply.revision != self.seen.0 {
                    self.seen = (reply.revision, Instant::now());
                    self.fresh = false;
                    self.view.touch();
                }
                if let Some(picked) = reply.picked {
                    let adds = self.view.pick.take().is_some_and(|(_, adds)| adds);
                    match picked {
                        Some(entity) => self.choose(entity, adds, cx),
                        None if !adds => self.select(Vec::new(), cx),
                        None => {}
                    }
                }
                let busy = reply.loading || Instant::now() < self.view.busy_until;
                if self.view.receive(reply, image) {
                    cx.notify();
                }
                if busy { BUSY_INTERVAL } else { INTERVAL }
            }
            Reply::Seen(Err(error)) => {
                self.view.pick = None;
                self.game = None;
                self.fail(error, cx);
                RETRY
            }
        }
    }

    fn fail(&mut self, error: anyhow::Error, cx: &mut Context<Self>) {
        let text = format!("{error:#}");
        if self.error.as_deref() != Some(&text) {
            self.error = Some(text);
            cx.notify();
        }
    }

    fn set_tree(&mut self, tree: ActorTree, cx: &mut Context<Self>) {
        let objects: HashSet<u64> = tree.objects.iter().map(|object| object.entity).collect();
        self.tree = tree;
        let before = self.selection.len();
        self.selection.retain(|entity| objects.contains(entity));
        if self.selection.len() != before {
            self.selection_changed(cx);
        }
        let path = self.doc.path.clone();
        Session::global(cx).update(cx, |session, _| session.undo.set_elsewhere(&path, objects));
    }

    fn queue(&mut self, command: Command, done: Option<Sender<Result<()>>>, cx: &mut Context<Self>) {
        // Something may have changed since the last picture (a value in Details).
        self.fresh = false;
        self.queue.push_back(Queued { command, done });
        self.view.touch();
        self.start(cx);
    }

    fn call(&mut self, what: impl Into<SharedString>, cx: &mut Context<Self>, call: impl FnOnce(&BrpClient) -> Result<Option<Vec<u64>>> + Send + 'static) {
        self.queue(Command::Call { what: what.into(), call: Box::new(call) }, None, cx);
    }

    /// Runs `ask` as soon as the objects are known, and answers on `done` when what it asked has been done and read.
    pub fn ask(&mut self, ask: impl FnOnce(&mut Self, &mut Context<Self>) -> Result<()> + 'static, done: Sender<Result<()>>, cx: &mut Context<Self>) {
        self.queue(Command::Ask(Box::new(ask)), Some(done), cx);
    }

    // ----- commands

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.queue(Command::Undo, None, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.queue(Command::Redo, None, cx);
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        self.queue(Command::Save, None, cx);
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.queue(Command::Revert, None, cx);
    }

    pub fn reopen(&mut self, cx: &mut Context<Self>) {
        self.queue(Command::Reopen, None, cx);
    }

    fn selected_keys(&self) -> Vec<String> {
        self.selection.iter().filter_map(|entity| self.tree.objects.iter().find(|object| object.entity == *entity)).map(|object| object.key.clone()).collect()
    }

    pub fn select(&mut self, selection: Vec<u64>, cx: &mut Context<Self>) {
        if self.selection != selection {
            self.selection = selection;
            self.selection_changed(cx);
            self.view.touch();
        }
    }

    fn selection_changed(&mut self, cx: &mut Context<Self>) {
        let main = self.selection.last().copied();
        self.details.update(cx, |details, cx| details.set_pinned_entity(main, cx));
        cx.notify();
    }

    /// A click on an object.
    pub(super) fn choose(&mut self, entity: u64, adds: bool, cx: &mut Context<Self>) {
        let mut selection = if adds { self.selection.clone() } else { Vec::new() };
        match selection.iter().position(|other| *other == entity) {
            Some(index) => {
                selection.remove(index);
            }
            None => selection.push(entity),
        }
        self.select(selection, cx);
        if let Some(index) = self.tree.objects.iter().position(|object| object.entity == entity) {
            self.tree_scroll.scroll_to_item(index);
        }
    }

    /// Where something new hangs from: the main selected object, or the root.
    fn parent(&self) -> u64 {
        self.selection.last().copied().unwrap_or(self.tree.root)
    }

    /// The selected objects that can be moved in the tree or deleted: not the root.
    fn movable(&self) -> Vec<u64> {
        self.selection.iter().copied().filter(|entity| *entity != self.tree.root).collect()
    }

    pub fn add(&mut self, kind: EntityKind, parent: Option<u64>, position: Option<[f32; 3]>, cx: &mut Context<Self>) {
        let parent = parent.unwrap_or_else(|| self.parent());
        self.call(trf("Add {kind}", &[("kind", &tr(kind.label()))]), cx, move |client| {
            // What a kind brings along (the sun of a sky) is not what was asked for.
            Ok(Some(client.create_entities(kind, Some(parent), position, None, None)?.into_iter().take(1).collect()))
        });
    }

    pub fn add_asset(&mut self, path: String, parent: Option<u64>, position: Option<[f32; 3]>, cx: &mut Context<Self>) {
        // A place is in the axes of the actor: there it hangs from its root.
        let parent = parent.unwrap_or_else(|| if position.is_some() { self.tree.root } else { self.parent() });
        let label = trf("Place {name}", &[("name", &crate::project::file_name(&path))]);
        let request = SpawnAsset { path, viewport: None, position, ground: None, name: None, parent: Some(parent) };
        self.call(label, cx, move |client| Ok(Some(vec![client.spawn_asset(&request)?])));
    }

    /// An asset dropped on the picture (`at`) or on an object of the tree.
    pub(super) fn drop_asset(&mut self, asset: &DraggedAsset, onto: Option<u64>, at: Option<Vec2>, cx: &mut Context<Self>) {
        match asset.kind {
            AssetKind::Material | AssetKind::MaterialInstance => match onto {
                Some(entity) => self.assign_material(entity, asset.path.clone(), cx),
                None => {
                    // Who is there is known to the game: asked as a click, answered here.
                    let Some(at) = at else { return };
                    let size = self.view.lens().size.max(Vec2::ONE);
                    let Some(mut params) = self.view.params(&self.doc.path, &self.selection) else { return };
                    params.pick = Some((at / size).into());
                    let (material, me) = (asset.path.clone(), cx.entity().downgrade());
                    let Some(client) = self.game.clone() else { return };
                    cx.spawn(async move |_, cx| {
                        let reply = cx.background_executor().spawn(async move { client.call_as::<ActorViewReply>(methods::VIEW, params) }).await;
                        let _ = me.update(cx, |this, cx| match reply.ok().and_then(|reply| reply.picked.flatten()) {
                            Some(entity) => this.assign_material(entity, material, cx),
                            None => {
                                Toast::info(tr("Drop the material on a mesh to assign it")).show(cx);
                            }
                        });
                    })
                    .detach();
                }
            },
            kind if crate::panels::viewport::places(kind) => {
                let position = at.and_then(|at| self.ground_at(at)).map(Into::into);
                self.add_asset(asset.path.clone(), onto, position, cx);
            }
            _ => {
                Toast::info(trf("{path} cannot be placed in an actor", &[("path", &asset.path)])).show(cx);
            }
        }
    }

    pub fn assign_material(&mut self, entity: u64, material: String, cx: &mut Context<Self>) {
        let model = self.tree.objects.iter().any(|object| object.entity == entity && object.components.iter().any(|name| name.ends_with("::AssetInstance")));
        Session::global(cx).update(cx, |session, cx| {
            if model { session.assign_slot_material(entity, None, material, cx) } else { session.assign_material(entity, material, cx) }
        });
        self.view.touch();
    }

    pub fn duplicate(&mut self, cx: &mut Context<Self>) {
        let entities = self.movable();
        if entities.is_empty() {
            return;
        }
        self.call(tr("Duplicate"), cx, move |client| {
            let group = client.serialize_entities(&entities)?;
            Ok(Some(client.spawn_entities(&SpawnEntities::from(&group))?.roots.into_iter().map(|(_, new)| new).collect()))
        });
    }

    pub fn delete(&mut self, cx: &mut Context<Self>) {
        let entities = self.movable();
        if entities.is_empty() {
            return;
        }
        self.call(tr("Delete"), cx, move |client| {
            client.despawn_entities(&entities)?;
            Ok(Some(Vec::new()))
        });
    }

    /// The clipboard is that of the level: objects go from one to the other.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let entities = self.movable();
        Session::global(cx).update(cx, |session, cx| session.copy(entities, cx));
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(mut group): Option<SerializedEntities> = Session::global(cx).read(cx).clipboard.clone() else { return };
        // Next to the originals if they are of this actor, otherwise in it.
        let here: HashSet<u64> = self.tree.objects.iter().map(|object| object.entity).collect();
        let root = self.tree.root;
        for info in &mut group.roots {
            info.parent = Some(info.parent.filter(|parent| here.contains(parent)).unwrap_or(root));
        }
        self.call(tr("Paste"), cx, move |client| {
            Ok(Some(client.spawn_entities(&SpawnEntities::from(&group))?.roots.into_iter().map(|(_, new)| new).collect()))
        });
    }

    pub fn reparent(&mut self, entities: Vec<u64>, parent: u64, cx: &mut Context<Self>) {
        self.call(tr("Reparent"), cx, move |client| {
            client.reparent(&entities, Some(parent))?;
            Ok(None)
        });
    }

    pub fn rename(&mut self, entity: u64, name: String, cx: &mut Context<Self>) {
        let same = self.tree.objects.iter().any(|object| object.entity == entity && object.name == name);
        if same || name.trim().is_empty() {
            return;
        }
        self.call(tr("Rename"), cx, move |client| {
            client.write_field(entity, brp::NAME, "", serde_json::Value::String(name))?;
            Ok(None)
        });
    }

    /// The object of an actor inside goes back to the values of its actor.
    pub fn reset(&mut self, entity: u64, cx: &mut Context<Self>) {
        self.call(tr("Reset to Default"), cx, move |client| {
            let request = oxide_protocol::actors::ResetActor { entity, component: None };
            client.call_as::<oxide_protocol::actors::Replaced>(methods::RESET, request)?;
            Ok(None)
        });
    }

    /// An actor inside becomes ordinary objects of this one.
    pub fn unpack(&mut self, entity: u64, cx: &mut Context<Self>) {
        self.call(tr("Unpack"), cx, move |client| {
            let done = client.call_as::<oxide_protocol::actors::Replaced>(methods::UNPACK, EntityId { entity })?;
            Ok(Some(done.after.roots.iter().map(|root| root.entity).collect()))
        });
    }

    /// The gizmo, or the control API.
    pub fn move_objects(&mut self, change: Change, start: bool, cx: &mut Context<Self>) {
        // A start not sent yet stays one.
        let start = start || self.moving.as_ref().is_some_and(|moving| moving.start);
        self.moving = Some(MoveObjects {
            session: self.doc.path.clone(),
            entities: self.selection.clone(),
            start,
            by: change.by.into(),
            turn: change.turn.map(|(axis, angle)| (axis.into(), angle)),
            scale: change.scale.map(Into::into),
        });
        self.view.touch();
        self.start(cx);
    }

    pub fn frame(&mut self, cx: &mut Context<Self>) {
        let places: Vec<_> = self.view.reply.places.iter().filter(|place| self.selection.contains(&place.entity) && place.entity != self.tree.root).cloned().collect();
        self.view.look_at(&places);
        self.start(cx);
        cx.notify();
    }

    // ----- menus

    fn open_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>, build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu) {
        self.menu = Some(ContextMenu::open(position, |this: &mut Self| &mut this.menu, window, cx, build));
        cx.notify();
    }

    fn row_menu(&mut self, entity: u64, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.contains(&entity) {
            self.select(vec![entity], cx);
        }
        let Some(object) = self.tree.objects.iter().find(|object| object.entity == entity).cloned() else { return };
        let own = !object.inside && entity != self.tree.root;
        let me = cx.entity();
        let clipboard = Session::global(cx).read(cx).clipboard.is_some();
        let path = self.doc.path.clone();
        self.open_menu(event.position, window, cx, move |menu, window, cx| {
            type Run = fn(&mut ActorEditor, u64, &mut Window, &mut Context<ActorEditor>);
            let entry = |icon: &str, label: &'static str, command: &str, enabled: bool, run: Run, cx: &App| {
                let me = me.clone();
                let tip = actions::find(command).and_then(|command| actions::keystroke_for(command, cx)).map(|key| crate::workspace::display_keystroke(&key).into());
                context_menu::item(icon, tr(label), tip).disabled(!enabled).on_click(move |_, window, cx| me.update(cx, |this, cx| run(this, entity, window, cx)))
            };
            let adder = me.clone();
            let inside = object.actor.clone().filter(|_| !object.key.is_empty());
            let mut menu = menu
                .submenu_with_icon(Some(icons::component("create")), tr("Add"), window, cx, move |menu, window, cx| add_menu(menu, &adder, &path, window, cx))
                .separator()
                .item(entry("rename", "Rename", "edit.rename", !object.inside, |this, entity, window, cx| this.start_rename(entity, window, cx), cx))
                .item(entry("duplicate", "Duplicate", "edit.duplicate", own, |this, _, _, cx| this.duplicate(cx), cx))
                .item(entry("copy", "Copy", "edit.copy", own, |this, _, _, cx| this.copy(cx), cx))
                .item(entry("paste", "Paste", "edit.paste", clipboard, |this, _, _, cx| this.paste(cx), cx))
                .item(entry("trash", "Delete", "edit.delete", own, |this, _, _, cx| this.delete(cx), cx))
                .separator()
                .item(entry("frame", "Frame Selected", "viewport.frame", true, |this, _, _, cx| this.frame(cx), cx));
            if let Some(actor) = inside {
                menu = menu.separator();
                if oxide_protocol::actors::is_actor_file(&actor) {
                    menu = menu.item(context_menu::item("actor", tr("Edit Actor"), None).on_click(move |_, _, cx| crate::asset_actions::open_asset(&actor, cx)));
                }
                menu = menu.item(entry("unpack", "Unpack", "", own, |this, entity, _, cx| this.unpack(entity, cx), cx));
            }
            if !object.changed.is_empty() {
                menu = menu.item(entry("reset-default", "Reset All Changes", "", true, |this, entity, _, cx| this.reset(entity, cx), cx));
            }
            menu
        });
    }

    fn start_rename(&mut self, entity: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(object) = self.tree.objects.iter().find(|object| object.entity == entity && !object.inside) else { return };
        let name = object.name.clone();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(name, window, cx);
            input
        });
        let subscription = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) && this.renaming.take().is_some() {
                let name = input.read(cx).value().trim().to_owned();
                this.rename(entity, name, cx);
                this.focus.focus(window, cx);
                cx.notify();
            }
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.renaming = Some((entity, input, subscription));
        cx.notify();
    }

    // ----- drawing

    fn toolbar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let dirty = self.doc.is_dirty();
        let session = Session::global(cx);
        let (mode, snap, steps) = {
            let state = session.read(cx);
            (state.gizmo_mode, state.snap, state.snap_steps)
        };
        let tip = |label: &'static str, command: &str, cx: &App| ui::tooltip(actions::tip(&tr(label), command, cx));
        let mode_button = |id: &'static str, icon: &str, label: &'static str, command: &str, wanted: GizmoMode, cx: &App| {
            ui::bar_button(id, icon, None, mode == wanted, move |_, _, cx| Session::global(cx).update(cx, |session, cx| session.set_gizmo_mode(wanted, cx)))
                .tooltip(tip(label, command, cx))
        };
        // The snap of the tool in use: the same steps as in the level.
        let kind = match mode {
            GizmoMode::Translate => SnapKind::Translate,
            GizmoMode::Rotate => SnapKind::Rotate,
            GizmoMode::Scale => SnapKind::Scale,
        };
        let step = steps[kind as usize];
        let snapping = kind.get(&snap).is_some();
        let path = self.doc.path.clone();
        let variant = path.clone();
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py(px(ui::BAR_PADDING_Y))
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(ui::save_button("actor-save", tr("Save"), dirty, cx.listener(|this, _, _, cx| this.save(cx))).tooltip(tip("Save the actor: every level that has it changes", "file.save_scene", cx)))
            .child(
                ui::bar_button("actor-undo", "undo", None, false, cx.listener(|this, _, _, cx| this.undo(cx)))
                    .tooltip(tip("Undo", "edit.undo", cx))
                    .when(!self.doc.can_undo(), |button| button.opacity(0.4)),
            )
            .child(
                ui::bar_button("actor-redo", "redo", None, false, cx.listener(|this, _, _, cx| this.redo(cx)))
                    .tooltip(tip("Redo", "edit.redo", cx))
                    .when(!self.doc.can_redo(), |button| button.opacity(0.4)),
            )
            .child(ui::bar_separator())
            .child(
                ui::bar_button("actor-add", "create", Some(tr("Add")), false, cx.listener(|this, _, window, cx| {
                    let (me, path, at) = (cx.entity(), this.doc.path.clone(), window.mouse_position());
                    this.open_menu(at, window, cx, move |menu, window, cx| add_menu(menu, &me, &path, window, cx));
                }))
                .tooltip(ui::tooltip(tr("Add an object to the selected one. Models, sounds and other actors can also be dragged here from the Content Browser."))),
            )
            .child(ui::bar_separator())
            .child(mode_button("actor-move", "move", "Move", "viewport.translate", GizmoMode::Translate, cx))
            .child(mode_button("actor-rotate", "rotate", "Rotate", "viewport.rotate", GizmoMode::Rotate, cx))
            .child(mode_button("actor-scale", "scale", "Scale", "viewport.scale", GizmoMode::Scale, cx))
            .child(
                ui::bar_button("actor-axes", if self.view.local { "axes-local" } else { "axes-actor" }, None, self.view.local, cx.listener(|this, _, _, cx| {
                    this.view.local = !this.view.local;
                    cx.notify();
                }))
                .tooltip(ui::tooltip(if self.view.local { tr("Handles along the axes of the object") } else { tr("Handles along the axes of the actor") })),
            )
            .child(
                ui::bar_button("actor-snap", ["snap-grid", "snap-angle", "snap-scale"][kind as usize], Some(kind.format(step).into()), snapping, move |_, _, cx| {
                    Session::global(cx).update(cx, |session, cx| {
                        let mut snap = session.snap;
                        kind.set(&mut snap, (!snapping).then_some(step));
                        session.set_snap(snap, cx);
                    });
                })
                .tooltip(ui::tooltip(tr("Move in steps. The size of the step is chosen in the bar of the level."))),
            )
            .child(ui::bar_separator())
            .child(ui::bar_button("actor-frame", "frame", None, false, cx.listener(|this, _, _, cx| this.frame(cx))).tooltip(tip("Frame Selected", "viewport.frame", cx)))
            .child(
                ui::bar_button("actor-all", "visualize", None, false, cx.listener(|this, _, _, cx| {
                    this.view.show_all();
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Frame the whole actor"))),
            )
            .child(
                ui::bar_button("actor-floor", "snap-grid", None, self.view.floor, cx.listener(|this, _, _, cx| {
                    this.view.floor = !this.view.floor;
                    this.view.touch();
                    cx.notify();
                }))
                .tooltip(ui::tooltip(tr("Show the ground under the actor"))),
            )
            .child(div().flex_1())
            .child(
                ui::bar_button("actor-variant", "actor", Some(tr("Create Variant")), false, move |_, _, cx| {
                    let made = crate::actors::create_variant(&variant, cx);
                    crate::asset_actions::report(made, tr("Cannot create the variant"), cx);
                })
                .tooltip(ui::tooltip(tr("A new actor that follows this one, except for what you change in it"))),
            )
            .child(
                ui::bar_button("actor-references", "references", None, false, move |_, _, cx| {
                    crate::panels::reference_viewer::show_references(crate::references::RefNode::Asset { path: path.clone() }, cx);
                })
                .tooltip(ui::tooltip(tr("Where this actor is used"))),
            )
            .into_any_element()
    }

    fn render_tree(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity().downgrade();
        let (select, reset, menu) = (me.clone(), me.clone(), me.clone());
        let actions = Actions {
            select: Rc::new(move |entity, event, _, cx| {
                let modifiers = event.modifiers();
                let _ = select.update(cx, |this, cx| {
                    if modifiers.shift && let Some(range) = this.range_to(entity) {
                        return this.select(range, cx);
                    }
                    if modifiers.control { this.choose(entity, true, cx) } else { this.select(vec![entity], cx) }
                });
            }),
            reset: Rc::new(move |entity, cx| {
                let _ = reset.update(cx, |this, cx| this.reset(entity, cx));
            }),
            menu: Some(Rc::new(move |entity, event, window, cx| {
                let _ = menu.update(cx, |this, cx| this.row_menu(entity, event, window, cx));
            })),
        };
        let mut rows = Vec::with_capacity(self.tree.objects.len());
        for index in 0..self.tree.objects.len() {
            let object = &self.tree.objects[index];
            let entity = object.entity;
            if let Some((_, input, _)) = self.renaming.as_ref().filter(|(renamed, ..)| *renamed == entity) {
                let indent = px(8. + object.depth as f32 * 14.);
                rows.push(div().h(px(actor_tree::ROW_HEIGHT)).pl(indent).pr_1().flex().items_center().child(Input::new(input).xsmall()).into_any_element());
                continue;
            }
            let can_move = !object.inside && entity != self.tree.root;
            let entities = if self.selection.contains(&entity) { self.movable() } else { vec![entity] };
            let label: SharedString = if entities.len() > 1 { trf("{count} objects", &[("count", &entities.len())]).into() } else { object.name.clone().into() };
            let drag = TreeDrag { entities, label };
            let row = actor_tree::row("actor-object", &self.tree, index, &self.selection, None, &actions, cx)
                .when(can_move, |row| row.on_drag(drag, |drag: &TreeDrag, _, _, cx| cx.new(|_| drag.clone())))
                .drag_over::<TreeDrag>(|style, _, _, _| style.bg(rgb(0x2a4a6a)))
                .on_drop(cx.listener(move |this, drag: &TreeDrag, _, cx| {
                    let entities: Vec<u64> = drag.entities.iter().copied().filter(|dragged| *dragged != entity).collect();
                    if !entities.is_empty() {
                        this.reparent(entities, entity, cx);
                    }
                }))
                .drag_over::<DraggedAsset>(|style, _, _, _| style.bg(rgb(0x2a4a6a)))
                .on_drop(cx.listener(move |this, asset: &DraggedAsset, _, cx| this.drop_asset(asset, Some(entity), None, cx)));
            rows.push(row.into_any_element());
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .child(ui::section_title(tr("Objects")))
            .child(ui::scroll_column("actor-objects", &self.tree_scroll, |this| this.children(rows)))
            .into_any_element()
    }

    /// The rows from the main selected object to this one (Shift and a click).
    fn range_to(&self, entity: u64) -> Option<Vec<u64>> {
        let place = |entity: u64| self.tree.objects.iter().position(|object| object.entity == entity);
        let (from, to) = (place(*self.selection.last()?)?, place(entity)?);
        let mut range: Vec<u64> = self.tree.objects[from.min(to)..=from.max(to)].iter().map(|object| object.entity).collect();
        if to < from {
            range.reverse();
        }
        Some(range)
    }

    /// What is worth saying over the picture.
    pub(super) fn view_note(&self) -> Option<AnyElement> {
        let error = self.error.clone().filter(|_| self.view.known.1 > 0);
        let text: SharedString = match error {
            Some(error) => error.into(),
            None if self.view.known.1 > 0 && nothing_in(&self.tree) => {
                tr("This actor is empty. Add objects from the bar, or drag them here from the Content Browser.")
            }
            None => return None,
        };
        Some(div().absolute().left_0().right_0().bottom(px(14.)).flex().justify_center().px_4().text_sm().text_color(rgb(ui::TEXT_DIM)).child(text).into_any_element())
    }

    fn splitter(&self, edge: Edge, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(match edge {
                Edge::Tree => "actor-tree-edge",
                Edge::Details => "actor-details-edge",
            })
            .w(px(5.))
            .h_full()
            .flex_none()
            .bg(rgb(ui::BORDER))
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .hover(|edge| edge.bg(rgb(ui::ACCENT)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let width = match edge {
                        Edge::Tree => this.tree_width,
                        Edge::Details => this.details_width,
                    };
                    this.edge = Some((edge, event.position.x, width));
                }),
            )
            .into_any_element()
    }

    fn resize_listeners(cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                    if phase != gpui::DispatchPhase::Capture {
                        return;
                    }
                    let _ = me.update(cx, |this, cx| {
                        let Some((edge, start, width)) = this.edge else { return };
                        if event.pressed_button != Some(MouseButton::Left) {
                            this.edge = None;
                            return;
                        }
                        let by = f32::from(event.position.x - start);
                        match edge {
                            Edge::Tree => this.tree_width = (width + by).clamp(*TREE_WIDTH.start(), *TREE_WIDTH.end()),
                            Edge::Details => this.details_width = (width - by).clamp(*DETAILS_WIDTH.start(), *DETAILS_WIDTH.end()),
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .size_0()
    }
}

/// The shapes, lights and the rest, then the other actors.
fn add_menu(mut menu: PopupMenu, editor: &Entity<ActorEditor>, path: &str, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    for (index, group) in ADD.iter().enumerate() {
        if index > 0 {
            menu = menu.separator();
        }
        for kind in *group {
            let (kind, editor) = (*kind, editor.clone());
            let icon = crate::workspace::command_icon(&format!("add.{}", kind.key())).unwrap_or("create");
            menu = menu.item(context_menu::item(icon, tr(kind.label()), None).on_click(move |_, _, cx| editor.update(cx, |this, cx| this.add(kind, None, None, cx))));
        }
    }
    let actors: Vec<_> = Session::global(cx).read(cx).actors.iter().filter(|entry| entry.actor != path && entry.error.is_none()).cloned().collect();
    if actors.is_empty() {
        return menu;
    }
    let editor = editor.clone();
    menu.separator().submenu_with_icon(Some(icons::component("actor")), tr("Actors"), window, cx, move |mut menu, _, _| {
        let mut category = None;
        for entry in &actors {
            if category.as_ref() != Some(&entry.category) {
                if !entry.category.is_empty() {
                    menu = menu.label(crate::i18n::tr_dyn(&entry.category));
                }
                category = Some(entry.category.clone());
            }
            let (actor, editor) = (entry.actor.clone(), editor.clone());
            let tip = (!entry.description.is_empty()).then(|| crate::i18n::tr_dyn(&entry.description));
            menu = menu.item(
                context_menu::item(icons::actor_icon(&entry.icon), entry.label.clone(), tip)
                    .on_click(move |_, _, cx| editor.update(cx, |this, cx| this.add_asset(actor.clone(), None, None, cx))),
            );
        }
        menu
    })
}

/// Runs in the background.
fn ask(step: Step) -> Reply {
    let tree = |client: &BrpClient, entity: u64| client.call_as::<ActorTree>(methods::TREE, EntityId { entity });
    match step {
        Step::Open(client, request) => {
            let opened = client.call_as::<OpenedActor>(methods::OPEN, request).and_then(|opened| {
                let tree = tree(&client, opened.root)?;
                Ok((opened, tree))
            });
            Reply::Opened(client, opened)
        }
        Step::Read(client, session) => {
            let read = client.call_as::<SavedActor>(methods::SAVE, ActorSession { session }).and_then(|saved| {
                let tree = tree(&client, saved.root)?;
                Ok((saved, tree))
            });
            Reply::Read(read)
        }
        Step::Call(client, what, call, done) => Reply::Called(what, call(&client), done),
        Step::Move(client, request) => {
            // If the game went away the next picture says so.
            let _ = client.call(methods::MOVE, serde_json::to_value(request).ok());
            Reply::Moved
        }
        Step::View(client, params, known) => Reply::Seen(client.call_as::<ActorViewReply>(methods::VIEW, params).map(|reply| {
            // Only a new image is copied; one that is being rewritten is skipped.
            let image = if !reply.shared.is_empty() && known != (reply.shared.clone(), reply.frame) {
                oxide_protocol::shared_image::read(&reply.shared).ok().flatten().and_then(|shared| {
                    let pixels = image::RgbaImage::from_raw(shared.width, shared.height, shared.data)?;
                    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
                })
            } else {
                None
            };
            (reply, image)
        })),
        Step::Stop | Step::Wait(_) => unreachable!("nothing to ask"),
    }
}

impl Render for ActorEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_render = Instant::now();
        // Outside the drawing: the round asks the workspace what is in view.
        if !self.running {
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = me.update(cx, |this, cx| this.start(cx));
            });
        }
        let toolbar = self.toolbar(cx);
        let tree = self.render_tree(cx);
        let view = self.render_view(window, cx);
        div()
            .track_focus(&self.focus)
            .key_context("ActorEditor")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .on_action(cx.listener(|this, _: &actions::Undo, _, cx| this.undo(cx)))
            .on_action(cx.listener(|this, _: &actions::Redo, _, cx| this.redo(cx)))
            .on_action(cx.listener(|this, _: &actions::SaveScene, _, cx| this.save(cx)))
            .on_action(cx.listener(|this, _: &actions::Copy, _, cx| this.copy(cx)))
            .on_action(cx.listener(|this, _: &actions::Paste, _, cx| this.paste(cx)))
            .on_action(cx.listener(|this, _: &actions::Duplicate, _, cx| this.duplicate(cx)))
            .on_action(cx.listener(|this, _: &actions::Delete, _, cx| this.delete(cx)))
            .on_action(cx.listener(|this, _: &actions::FrameSelected, _, cx| this.frame(cx)))
            .on_action(cx.listener(|this, _: &actions::Rename, window, cx| {
                if let Some(entity) = this.selection.last().copied() {
                    this.start_rename(entity, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &actions::SelectAll, _, cx| {
                let all = this.tree.objects.iter().filter(|object| object.entity != this.tree.root && !object.inside).map(|object| object.entity).collect();
                this.select(all, cx);
            }))
            .on_action(cx.listener(|this, _: &actions::SelectNone, _, cx| {
                if !this.cancel_drag(cx) {
                    this.select(Vec::new(), cx);
                }
            }))
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(div().w(px(self.tree_width)).flex_none().h_full().child(tree))
                    .child(self.splitter(Edge::Tree, cx))
                    .child(div().flex_1().min_w(px(0.)).h_full().child(view))
                    .child(self.splitter(Edge::Details, cx))
                    .child(div().w(px(self.details_width)).flex_none().h_full().min_h(px(0.)).child(self.details.clone())),
            )
            .children(self.menu.as_ref().map(ContextMenu::render))
            .child(Self::resize_listeners(cx))
    }
}

/// An actor just made: one object, with only what every object has.
fn nothing_in(tree: &ActorTree) -> bool {
    const PLAIN: [&str; 6] = ["Name", "Transform", "Visibility", "ActorClass", "ActorObject", "ActorDocument"];
    let [root] = tree.objects.as_slice() else { return false };
    root.actor.is_none() && root.components.iter().all(|component| PLAIN.contains(&component.rsplit("::").next().unwrap_or_default()))
}
