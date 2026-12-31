//! The editor of an animation asset: an `.oxanim` (the graph of a pose) or a
//! glTF with clips. It opens like the other asset documents (double click
//! in the Content Browser) and has panels of its own:
//!
//! - **Preview**: the animated model, rendered by the game in a studio outside
//!   the scene (`oxide.animation.preview.*`) and shown here as an image; below,
//!   the timeline with play/pause, loop, scrub and the time; dragging
//!   on the image orbits around the character, the wheel zooms in.
//! - **Clips**: the clips (duration, loop, root motion, retarget); a click plays
//!   one on its own, "Whole Graph" goes back to the graph, "+ Clips" adds the
//!   animations of another file. For a glTF,
//!   "Create Animation Graph" writes an `.oxanim` with one clip per state.
//! - **Skeleton**: the tree of bones; the chosen one is highlighted in the preview.
//! - **Graph** (`anim_canvas.rs`): the nodes, the states, the blend spaces, drawn.
//! - **State Machine**: the same file as tables: parameters editable live, states
//!   and transitions of a machine, with the current state highlighted.
//! - **Inspector** (`anim_inspector.rs`): what is chosen in the graph or in the tables.
//!
//! The edited definition becomes the draft of the document, as for shaders and
//! effects: ● on the tab, Save / Revert, confirmation on close. The game plays the
//! draft at once, as long as it has no errors; Save writes the RON into Content
//! (the comments of the file are not kept).
//!
//! The panels share one [`AnimSession`] per asset. The game's studio
//! is only one: the document drawn last takes it.

use gpui_component::scroll::ScrollableElement as _;
use super::anim_canvas::{AnimCanvasPanel, motion_label};
use super::anim_edit::{self, Inside, Place};
use super::anim_inspector::{AnimInspectorPanel, transition_label};
use super::animation::{ParamSliders, ParamTarget, dim, machine_view, params_view, section};
use super::content_browser::DraggedAsset;
use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::toasts::Toast;
use crate::ui;
use crate::workspace::Workspace;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Global, MouseButton, MouseMoveEvent,
    ObjectFit, Point, Render, RenderImage, ScrollEvent, SharedString, Subscription, Window, div, img, prelude::*, px, rgb,
};
use gpui_component::dock::{BasePanel, DockArea, DockLayout, PanelEvent, panel_handle, register_panel};
use gpui_component::Sizable as _;
use gpui_component::button::Button;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use oxide_protocol::animation::{
    ANY_STATE, AnimGraphDef, AnimatorList, AnimatorRow, AnimatorState, ClipDef, ClipInfo, GraphInfo, Motion, ParamValue, PreviewFrame, PreviewShow, StateDef, StateMachineDef, methods,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const PREVIEW_NAME: &str = "oxide.anim_preview";
pub const CLIPS_NAME: &str = "oxide.anim_clips";
pub const SKELETON_NAME: &str = "oxide.anim_skeleton";
pub const GRAPH_NAME: &str = "oxide.anim_graph";
pub const CANVAS_NAME: &str = "oxide.anim_canvas";
pub const INSPECTOR_NAME: &str = "oxide.anim_inspector";

/// Frames per second asked of the game.
const FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// By how many pixels the panel must change to ask for a new image, and
/// how often at most: while dragging an edge one is not redone every frame.
const RESIZE_STEP: u32 = 8;
const RESIZE_INTERVAL: Duration = Duration::from_millis(250);
/// How often the definition (clips, errors) is read again.
const INFO_INTERVAL: Duration = Duration::from_millis(1500);
/// How often the characters of the level are asked, and the one that is watched.
const LEVEL_INTERVAL: Duration = Duration::from_millis(1500);
const WATCH_INTERVAL: Duration = Duration::from_millis(66);
/// How long to wait for the game to reload the file just saved.
const SAVED_HOLD: Duration = Duration::from_secs(15);
/// Undo steps kept per document.
const MAX_UNDO: usize = 100;

thread_local! {
    static BUILDING: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Asks the studio of the game for its image. `known` is the one the caller has.
pub fn fetch_frame(client: &crate::brp::BrpClient, known: (String, u64)) -> anyhow::Result<(PreviewFrame, Option<Arc<RenderImage>>)> {
    let frame: PreviewFrame = serde_json::from_value(client.call(methods::PREVIEW_FRAME, None)?)?;
    // Only a new image is copied. If it cannot be read (the game has just resized it) the
    // previous one stays.
    let image = if !frame.shared.is_empty() && known != (frame.shared.clone(), frame.frame) {
        oxide_protocol::shared_image::read(&frame.shared).ok().flatten().and_then(|shared| {
            let pixels = image::RgbaImage::from_raw(shared.width, shared.height, shared.data)?;
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
        })
    } else {
        None
    };
    Ok((frame, image))
}

/// Who has the studio: the path of a document, or the name that somebody else gave.
pub fn studio_owner(cx: &mut App) -> Option<(String, Option<u16>)> {
    cx.default_global::<AnimSessions>().owner.clone()
}

pub fn take_studio(owner: Option<(String, Option<u16>)>, cx: &mut App) {
    cx.default_global::<AnimSessions>().owner = owner;
}

/// `true` if the asset opens with the animation editor.
pub fn handles(path: &str, kind: oxide_project::AssetKind, cx: &App) -> bool {
    match kind {
        oxide_project::AssetKind::AnimGraph => true,
        oxide_project::AssetKind::Gltf => {
            ProjectState::global(cx).read(cx).current.as_ref().and_then(|open| open.record(path)).is_some_and(|r| !r.animations.is_empty())
        }
        _ => false,
    }
}

/// `true` if the saved state of a dock contains our panels (the layout
/// of the animation editors is not remembered: it is always the default).
pub fn is_anim_layout(state: &Value) -> bool {
    let text = state.to_string();
    [PREVIEW_NAME, CLIPS_NAME, SKELETON_NAME, GRAPH_NAME, CANVAS_NAME, INSPECTOR_NAME].iter().any(|name| text.contains(name))
}

pub fn register(cx: &mut App) {
    register_panel(cx, PREVIEW_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimPreviewPanel::new(path, cx)))
    });
    register_panel(cx, CLIPS_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimClipsPanel::new(path, cx)))
    });
    register_panel(cx, SKELETON_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimSkeletonPanel::new(path, cx)))
    });
    register_panel(cx, GRAPH_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimGraphPanel::new(path, cx)))
    });
    register_panel(cx, CANVAS_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimCanvasPanel::new(path, cx)))
    });
    register_panel(cx, INSPECTOR_NAME, |_, _, cx| {
        let path = BUILDING.with(|b| b.borrow().clone()).unwrap_or_default();
        panel_handle(cx.new(|cx| AnimInspectorPanel::new(path, cx)))
    });
}

/// A graph: the preview above the clips on the left, the graph in the middle, the
/// Inspector on the right. A glTF: clips, preview, the clips as states and Details.
pub fn fill_area(area: &Entity<DockArea>, path: &str, details: Arc<dyn gpui_component::dock::BasePanelView>, window: &mut Window, cx: &mut App) {
    BUILDING.with(|b| *b.borrow_mut() = Some(path.to_owned()));
    let preview = panel_handle(cx.new(|cx| AnimPreviewPanel::new(path.to_owned(), cx)));
    let clips = panel_handle(cx.new(|cx| AnimClipsPanel::new(path.to_owned(), cx)));
    let skeleton = panel_handle(cx.new(|cx| AnimSkeletonPanel::new(path.to_owned(), cx)));
    let graph = panel_handle(cx.new(|cx| AnimGraphPanel::new(path.to_owned(), cx)));
    let clips = DockLayout::tabs().panel_view(clips, cx).panel_view(skeleton, cx).active_index(0);
    let preview = DockLayout::tabs().panel_view(preview, cx);
    let layout = if path.to_ascii_lowercase().ends_with(".oxanim") {
        let canvas = panel_handle(cx.new(|cx| AnimCanvasPanel::new(path.to_owned(), cx)));
        let inspector = panel_handle(cx.new(|cx| AnimInspectorPanel::new(path.to_owned(), cx)));
        DockLayout::h_split()
            .child(DockLayout::v_split().child(preview, Some(px(380.))).child(clips, None), Some(px(340.)))
            .child(DockLayout::tabs().panel_view(canvas, cx).panel_view(graph, cx).active_index(0), None)
            .child(DockLayout::tabs().panel_view(inspector, cx).panel_view(details, cx).active_index(0), Some(px(330.)))
    } else {
        DockLayout::h_split()
            .child(clips, Some(px(280.)))
            .child(preview, None)
            .child(DockLayout::tabs().panel_view(graph, cx).panel_view(details, cx).active_index(0), Some(px(420.)))
    };
    area.update(cx, |area, cx| area.set_center(layout, window, cx));
    BUILDING.with(|b| *b.borrow_mut() = None);
}

/// The game has animations of this model: some files have none, and the import settings can leave
/// them out.
fn has_animations(record: &oxide_project::AssetRecord) -> bool {
    !record.animations.is_empty() && !leaves_animations_out(record)
}

fn leaves_animations_out(record: &oxide_project::AssetRecord) -> bool {
    record.gltf.as_ref().is_some_and(|settings| settings.animations == Some(false))
}

/// Finds a file with animations and the model of a graph in the project. What it gives reads
/// them: to be called away from the interface, a file can be long to read.
pub fn clip_files(model: &str, file: &str, cx: &App) -> Result<impl FnOnce() -> Result<anim_edit::ClipFiles, String> + Send + use<>, String> {
    let project = ProjectState::global(cx).read(cx).current.as_ref().ok_or_else(|| tr("No project is open.").to_string())?;
    let find = |path: &str| project.record(path).filter(|record| record.kind == oxide_project::AssetKind::Gltf);
    let record = find(file).ok_or_else(|| trf("\"{file}\" is not a model in the Content.", &[("file", &file)]))?;
    // The game does not have them, whatever is in the file.
    if leaves_animations_out(record) {
        return Err(trf("The import settings of \"{file}\" leave its animations out.", &[("file", &file)]));
    }
    let what = |record: &oxide_project::AssetRecord| (record.path.clone(), record.gltf.as_ref().and_then(|settings| settings.scale).filter(|scale| *scale > 0.0).unwrap_or(1.0));
    let ((file, scale), model) = (what(record), find(model).filter(|model| model.path != file).map(what));
    let content = project.content_dir();
    Ok(move || {
        let read = |path: &str, scale: f32| anim_edit::ClipFile::read(&content, path, scale).map_err(|err| trf("\"{file}\" cannot be read: {error}", &[("file", &path), ("error", &format!("{err:#}"))]));
        // A model that cannot be read is nobody's skeleton: its own error is told elsewhere.
        Ok(anim_edit::ClipFiles { file: read(&file, scale)?, model: model.and_then(|(path, scale)| read(&path, scale).ok()) })
    })
}

fn log(level: crate::log::Level, text: String, cx: &mut App) {
    Session::global(cx).update(cx, |session, cx| {
        session.log.editor(level, text);
        cx.notify();
    });
}

// ---------------------------------------------------------------------------
// Shared session

/// What is chosen in the place that is open; parameters and clips are of the whole file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selection {
    #[default]
    Nothing,
    /// Nodes of the graph, by name.
    Nodes(Vec<String>),
    /// States of the machine, by name.
    States(Vec<String>),
    Transition(usize),
    /// A clip of the blend space.
    Point(usize),
    Comment(usize),
    Param(usize),
    Clip(usize),
    MotionSet(usize),
}

impl Selection {
    /// The same thing after an Undo, that may have put others before it or taken them away.
    fn followed(self, before: &AnimGraphDef, after: &AnimGraphDef) -> Self {
        fn at<T>(index: usize, before: &[T], after: &[T], name: impl Fn(&T) -> &str) -> Option<usize> {
            let chosen = name(before.get(index)?);
            // With as many as before, one that is not found has only another name.
            after.iter().position(|one| name(one) == chosen).or((before.len() == after.len()).then_some(index))
        }
        let found = match self {
            Self::Param(index) => at(index, &before.parameters, &after.parameters, |param| &param.name).map(Self::Param),
            Self::Clip(index) => at(index, &before.clips, &after.clips, |clip| &clip.name).map(Self::Clip),
            Self::MotionSet(index) => at(index, &before.motion_sets, &after.motion_sets, |set| &set.name).map(Self::MotionSet),
            other => Some(other),
        };
        found.unwrap_or(Self::Nothing)
    }
}

pub struct AnimSession {
    pub path: String,
    pub is_graph: bool,
    pub info: Option<GraphInfo>,
    pub frame: Option<PreviewFrame>,
    /// Already decoded: it is replaced only when the new one is ready.
    pub image: Option<Arc<RenderImage>>,
    /// Replaced images, to be removed from the GPU at the next draw.
    stale: Vec<Arc<RenderImage>>,
    pub show: PreviewShow,
    /// Where the preview sends a character with motion matching: metres per second, degrees
    /// to the right of where it looks, degrees per second.
    pub steer: [f32; 3],
    pub bone: Option<String>,
    /// Physical pixels of the panel, and those of the last image requested.
    wanted_size: [u32; 2],
    sent_size: [u32; 2],
    last_resize: Option<Instant>,
    pub error: Option<String>,
    /// The graph, the state machine or the blend space that is open.
    pub place: Place,
    pub selection: Selection,
    /// Definition edited and not yet saved.
    pub edited: Option<AnimGraphDef>,
    /// Just saved: it holds until the game has reloaded the file,
    /// otherwise the next edit would start from the old version.
    saved: Option<(AnimGraphDef, Instant)>,
    undo: Vec<AnimGraphDef>,
    redo: Vec<AnimGraphDef>,
    /// The definition before the drag that is going on.
    hold: Option<AnimGraphDef>,
    /// The game plays the draft, not the file.
    trying: bool,
    /// The character of the level whose values are shown; `None`: the preview's.
    pub watch: Option<u64>,
    /// Its name: a character that comes back to life is another object.
    watch_name: Option<String>,
    watched: Option<AnimatorState>,
    /// The characters of the level that use this graph.
    pub characters: Vec<AnimatorRow>,
    level_in_flight: bool,
    last_level: Option<Instant>,
    last_watch: Option<Instant>,
    /// Why the last edit was refused.
    pub refused: Option<String>,
    pub orbit: [f32; 3],
    frame_in_flight: bool,
    last_frame: Option<Instant>,
    info_in_flight: bool,
    last_info: Option<Instant>,
    opening: bool,
}

/// [`AnimSession::steer`] as the game takes it: metres per second ahead and to the right,
/// degrees per second.
fn steer_for_game([speed, side, turn]: [f32; 3]) -> [f32; 3] {
    let (right, ahead) = side.to_radians().sin_cos();
    [speed * ahead, speed * right, turn]
}

/// The preview plays on its own a clip that the graph does not have any more.
fn plays_a_lost_clip(frame: &PreviewFrame, def: &AnimGraphDef) -> bool {
    frame.clip.as_ref().is_some_and(|clip| def.clip(clip).is_none())
}

/// A document closed without saving: the game goes back to the file.
pub fn draft_dropped(path: &str, cx: &mut App) {
    let session = cx.try_global::<AnimSessions>().and_then(|all| all.sessions.get(path).cloned());
    if let Some(session) = session {
        session.update(cx, |session, cx| session.drop_draft(cx));
    }
}

/// The open sessions and which one holds the game's studio.
#[derive(Default)]
struct AnimSessions {
    sessions: HashMap<String, Entity<AnimSession>>,
    /// The preview asset in the game and the BRP port of that game.
    owner: Option<(String, Option<u16>)>,
    /// The window that shows it, and when it last did.
    used: Option<(gpui::WindowId, Instant)>,
    /// A panel of this window waits for its turn.
    waiting: bool,
}

/// A window that has not drawn the studio for this long does not need it any more.
const LEFT: Duration = Duration::from_millis(800);

/// The game has one studio: with an animation in more windows it is of the one in use, and the
/// others keep their last image. `true`: this window can take it.
pub fn use_studio(window: &Window, mine: bool, cx: &mut App) -> bool {
    let own = window.window_handle().window_id();
    let sessions = cx.default_global::<AnimSessions>();
    let theirs = sessions.used.is_some_and(|(other, when)| other != own && when.elapsed() < LEFT);
    if !mine && theirs && !window.is_window_active() {
        return false;
    }
    sessions.used = Some((own, Instant::now()));
    true
}

impl Global for AnimSessions {}

impl AnimSession {
    pub fn get(path: &str, cx: &mut App) -> Entity<AnimSession> {
        if !cx.has_global::<AnimSessions>() {
            cx.set_global(AnimSessions::default());
        }
        if let Some(session) = cx.global::<AnimSessions>().sessions.get(path) {
            return session.clone();
        }
        let is_graph = path.to_ascii_lowercase().ends_with(".oxanim");
        let owned = path.to_owned();
        let session = cx.new(|_| AnimSession {
            path: owned,
            is_graph,
            info: None,
            frame: None,
            image: None,
            stale: Vec::new(),
            show: PreviewShow::default(),
            steer: [0.0; 3],
            bone: None,
            wanted_size: [0; 2],
            sent_size: [0; 2],
            last_resize: None,
            error: None,
            place: Place::default(),
            selection: Selection::Nothing,
            edited: None,
            saved: None,
            undo: Vec::new(),
            redo: Vec::new(),
            hold: None,
            trying: false,
            watch: None,
            watch_name: None,
            watched: None,
            characters: Vec::new(),
            level_in_flight: false,
            last_level: None,
            last_watch: None,
            refused: None,
            orbit: [30.0, 8.0, 3.4],
            frame_in_flight: false,
            last_frame: None,
            info_in_flight: false,
            last_info: None,
            opening: false,
        });
        cx.global_mut::<AnimSessions>().sessions.insert(path.to_owned(), session.clone());
        session
    }

    /// The definition to show: the edited one or the game's one.
    pub fn def(&self) -> Option<&AnimGraphDef> {
        self.edited
            .as_ref()
            .or(self.saved.as_ref().map(|(def, _)| def))
            .or_else(|| self.info.as_ref()?.graph.as_ref())
    }

    /// What the animation does now: in the preview, or on the character that is watched.
    pub fn state(&self) -> Option<&AnimatorState> {
        match self.watch {
            Some(_) => self.watched.as_ref(),
            // A clip played on its own says nothing about the graph.
            None => self.frame.as_ref().filter(|frame| frame.clip.is_none())?.state.as_ref(),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Opens a graph, a state machine or a blend space.
    pub fn go(&mut self, place: Place, cx: &mut Context<Self>) {
        if self.def().is_some_and(|def| place.exists(def)) && place != self.place {
            self.place = place;
            self.selection = Selection::Nothing;
            self.refused = None;
            cx.notify();
        }
    }

    pub fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        if self.selection != selection {
            self.selection = selection;
            self.refused = None;
            cx.notify();
        }
    }

    /// Sends the character of the preview somewhere, to try motion matching.
    pub fn steer(&mut self, steer: [f32; 3], cx: &mut Context<Self>) {
        self.steer = steer;
        self.set(json!({ "clip": "", "playing": true, "steer": steer_for_game(steer) }), cx);
        cx.notify();
    }

    /// Shows the live values of a character of the level, or of the preview.
    pub fn watch(&mut self, entity: Option<u64>, cx: &mut Context<Self>) {
        self.watch = entity;
        self.watch_name = entity.and_then(|entity| self.characters.iter().find(|row| row.entity == entity)).map(|row| row.name.clone());
        self.watched = None;
        self.last_watch = None;
        cx.notify();
    }

    /// The definition from its file, when the game has not told it yet.
    pub fn read_file(&mut self, cx: &mut Context<Self>) {
        if self.def().is_some() || !self.is_graph {
            return;
        }
        self.saved = self.on_disk(cx).map(|def| (def, Instant::now()));
    }

    fn on_disk(&self, cx: &App) -> Option<AnimGraphDef> {
        let file = ProjectState::global(cx).read(cx).current.as_ref()?.content_dir().join(&self.path);
        AnimGraphDef::from_ron(&std::fs::read_to_string(file).ok()?).ok()
    }

    /// Gives values to the parameters of the character that is shown.
    pub fn set_params(&mut self, params: serde_json::Map<String, Value>, cx: &mut Context<Self>) {
        match self.watch {
            None => self.set(json!({ "params": params }), cx),
            Some(entity) => {
                for (name, value) in params {
                    self.send(methods::SET_PARAM, json!({ "entity": entity, "name": name, "value": value }), cx);
                }
            }
        }
    }

    /// Asks for the characters of the level that use this graph, and for the values of
    /// the one that is watched.
    fn tick_level(&mut self, client: &Arc<crate::brp::BrpClient>, cx: &mut Context<Self>) {
        if self.level_in_flight || !self.is_graph {
            return;
        }
        let list = self.last_level.is_none_or(|t| t.elapsed() >= LEVEL_INTERVAL);
        let watch = self.watch.filter(|_| self.last_watch.is_none_or(|t| t.elapsed() >= WATCH_INTERVAL));
        if !list && watch.is_none() {
            return;
        }
        self.level_in_flight = true;
        let now = Instant::now();
        if list {
            self.last_level = Some(now);
        }
        self.last_watch = Some(now);
        let client = client.clone();
        cx.spawn(async move |this, cx| {
            let (rows, state) = cx
                .background_executor()
                .spawn(async move {
                    let rows = list.then(|| client.call(methods::LIST, None).ok().and_then(|list| serde_json::from_value::<AnimatorList>(list).ok())).flatten();
                    let state = watch.and_then(|entity| serde_json::from_value::<AnimatorState>(client.call(methods::INSPECT, Some(json!({ "entity": entity }))).ok()?).ok());
                    (rows, state)
                })
                .await;
            this.update(cx, |this, cx| {
                this.level_in_flight = false;
                if let Some(rows) = rows {
                    this.characters = rows.animators.into_iter().filter(|row| row.graph == this.path).collect();
                    let now = this.watch.and_then(|entity| this.characters.iter().find(|row| row.entity == entity));
                    match (this.watch, now) {
                        (Some(_), Some(row)) => this.watch_name = Some(row.name.clone()),
                        // It left the level: the one that took its name, or the preview.
                        (Some(_), None) => this.watch = this.characters.iter().find(|row| Some(&row.name) == this.watch_name.as_ref()).map(|row| row.entity),
                        (None, _) => {}
                    }
                }
                if watch.is_some() && watch == this.watch {
                    this.watched = state;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The game plays the draft, also in the level, without waiting for Save.
    fn try_out(&mut self, def: &AnimGraphDef, cx: &mut Context<Self>) {
        if self.is_graph && def.validate().is_empty() {
            self.trying = true;
            self.send(methods::TRY_GRAPH, json!({ "path": self.path, "graph": def }), cx);
        }
    }

    /// The draft is gone: the game goes back to the file.
    fn stop_trying(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.trying) {
            self.send(methods::TRY_GRAPH, json!({ "path": self.path, "graph": null }), cx);
        }
    }

    /// Asks the game for images and the definition, at the right pace. It is called by the
    /// `render` of the panels (only visible panels are drawn).
    pub fn tick(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Draft saved or thrown away elsewhere (document closed, control API).
        if self.edited.is_some() && self.hold.is_none() && !super::asset_document::is_dirty(&self.path) {
            let edited = self.edited.take().expect("checked above");
            let file = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir().join(&self.path));
            let on_disk = file.and_then(|file| std::fs::read_to_string(file).ok());
            if on_disk.is_some() && on_disk == edited.to_ron().ok() {
                self.saved = Some((edited, Instant::now()));
                self.trying = false;
            } else {
                self.stop_trying(cx);
                self.forget_history();
            }
        }
        if let Some((def, since)) = &self.saved
            && (since.elapsed() > SAVED_HOLD || self.info.as_ref().and_then(|info| info.graph.as_ref()) == Some(def))
        {
            self.saved = None;
        }
        let (client, port) = {
            let session = Session::global(cx).read(cx);
            (session.client(), session.brp_port())
        };
        let Some(client) = client else {
            self.error = Some(tr("Loading…").to_string());
            return;
        };
        self.tick_level(&client, cx);
        // The game's studio: this document takes it (also after a
        // game restart, which changes the port).
        let owner = cx.global::<AnimSessions>().owner.clone();
        let mine = owner.as_ref().map(|(p, port_)| (p.as_str(), *port_)) == Some((self.path.as_str(), port));
        if !use_studio(window, mine, cx) {
            // It looks again in a moment: the other window may close.
            if !std::mem::replace(&mut cx.global_mut::<AnimSessions>().waiting, true) {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(LEFT).await;
                    let _ = this.update(cx, |_, cx| {
                        cx.global_mut::<AnimSessions>().waiting = false;
                        cx.notify();
                    });
                })
                .detach();
            }
            return;
        }
        if !mine && !self.opening {
            self.opening = true;
            let size = (self.wanted_size[0] > 0).then_some(self.wanted_size);
            self.sent_size = self.wanted_size;
            let params = if self.is_graph { json!({ "graph": self.path, "size": size }) } else { json!({ "model": self.path, "size": size }) };
            let steer = self.steer;
            // A studio just opened knows nothing of what was chosen here.
            let chosen = json!({ "orbit": self.orbit, "show": self.show, "bone": self.bone.clone().unwrap_or_default(), "steer": steer_for_game(steer) });
            let path = self.path.clone();
            let client = client.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        client.call(methods::PREVIEW_OPEN, Some(params))?;
                        client.call(methods::PREVIEW_SET, Some(chosen))
                    })
                    .await;
                this.update(cx, |this, cx| {
                    this.opening = false;
                    match result {
                        Ok(_) => {
                            cx.global_mut::<AnimSessions>().owner = Some((path, port));
                            this.error = None;
                            // Chosen while the studio was opening.
                            if this.steer != steer {
                                this.steer(this.steer, cx);
                            }
                        }
                        Err(err) => {
                            this.error = Some(format!("{err:#}"));
                            // Retry shortly (the graph may still be loading).
                            this.last_frame = Some(Instant::now() + Duration::from_millis(500));
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }
        let resized = (0..2).any(|i| self.wanted_size[i].abs_diff(self.sent_size[i]) >= RESIZE_STEP);
        if resized && self.last_resize.is_none_or(|t| t.elapsed() >= RESIZE_INTERVAL) {
            self.last_resize = Some(Instant::now());
            self.sent_size = self.wanted_size;
            self.set(json!({ "size": self.sent_size }), cx);
        }
        if !self.frame_in_flight && self.last_frame.is_none_or(|t| t.elapsed() >= FRAME_INTERVAL) {
            self.frame_in_flight = true;
            self.last_frame = Some(Instant::now());
            let client = client.clone();
            let known = self.frame.as_ref().map(|f| (f.shared.clone(), f.frame)).unwrap_or_default();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { fetch_frame(&client, known) })
                    .await;
                this.update(cx, |this, cx| {
                    this.frame_in_flight = false;
                    match result {
                        Ok((frame, image)) => {
                            if !frame.open {
                                // The game restarted or the studio was closed.
                                cx.global_mut::<AnimSessions>().owner = None;
                            }
                            if let Some(image) = image {
                                this.stale.extend(this.image.replace(image));
                            }
                            this.error = frame.error.clone();
                            // Deleted, or gone with an undo: nothing would play it, and the
                            // panels would show no state of the graph that plays instead.
                            let lost = this.is_graph && this.def().is_some_and(|def| plays_a_lost_clip(&frame, def));
                            // Another document may have taken the studio while the image was coming.
                            if lost && studio_owner(cx).is_some_and(|(owner, _)| owner == this.path) {
                                this.set(json!({ "clip": "", "playing": true }), cx);
                            }
                            this.frame = Some(frame);
                        }
                        Err(err) => this.error = Some(format!("{err:#}")),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FRAME_INTERVAL).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        if !self.info_in_flight && self.last_info.is_none_or(|t| t.elapsed() >= INFO_INTERVAL) {
            self.info_in_flight = true;
            self.last_info = Some(Instant::now());
            let path = self.path.clone();
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { Ok::<GraphInfo, anyhow::Error>(serde_json::from_value(client.call(methods::GRAPH, Some(json!({ "path": path })))?)?) })
                    .await;
                this.update(cx, |this, cx| {
                    this.info_in_flight = false;
                    if let Ok(info) = result {
                        // Before the full load it is requested again soon.
                        if !info.ready && info.errors.is_empty() {
                            this.last_info = Some(Instant::now() - INFO_INTERVAL + Duration::from_millis(300));
                        }
                        this.info = Some(info);
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Sends a command to the preview.
    pub fn send(&mut self, method: &'static str, params: Value, cx: &mut Context<Self>) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(method, Some(params)) }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.error = Some(format!("{err:#}"));
                }
                this.last_frame = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set(&mut self, params: Value, cx: &mut Context<Self>) {
        self.send(methods::PREVIEW_SET, params, cx);
    }

    /// Saves the draft into the Content file, as for shaders and effects: Content
    /// reimports it and the game hot-reloads it.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = super::asset_document::save_draft(&self.path, cx) {
            self.error = Some(format!("{err:#}"));
        } else {
            self.saved = self.edited.take().map(|def| (def, Instant::now()));
            self.trying = false;
            self.last_info = None;
        }
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    /// Throws away the unsaved edits.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        super::asset_document::discard_draft(&self.path);
        self.drop_draft(cx);
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn drop_draft(&mut self, cx: &mut Context<Self>) {
        self.edited = None;
        self.stop_trying(cx);
        self.forget_history();
        if let Some(def) = self.def() {
            self.place = self.place.nearest(def);
        }
    }

    /// Edits the definition: the edited copy becomes the draft of the document (● on
    /// the tab, Save/Revert, confirmation on close). An edit may be refused: then
    /// nothing changes. A name that changes takes the open place and the selection along.
    pub fn try_edit<R>(&mut self, change: impl FnOnce(&mut AnimGraphDef) -> Result<R, String>, cx: &mut Context<Self>) -> Option<R> {
        let now = self.def()?.clone();
        let mut def = now.clone();
        let result = match change(&mut def) {
            Ok(result) => {
                self.refused = None;
                let before = self.hold.take().unwrap_or(now);
                if def != before {
                    self.follow_names(&before, &def);
                    self.remember(before);
                    self.put_draft(def, cx);
                }
                Some(result)
            }
            Err(reason) => {
                self.refused = Some(reason);
                None
            }
        };
        cx.notify();
        result
    }

    /// An edit during a drag: seen at once, a single step to undo when it ends ([`Self::settle`]).
    pub fn drag_edit(&mut self, change: impl FnOnce(&mut AnimGraphDef), cx: &mut Context<Self>) {
        let Some(now) = self.def().cloned() else { return };
        let mut def = now.clone();
        change(&mut def);
        self.hold.get_or_insert(now);
        self.edited = Some(def);
        cx.notify();
    }

    /// The drag ended.
    pub fn settle(&mut self, cx: &mut Context<Self>) {
        let Some(before) = self.hold.take() else { return };
        let Some(def) = self.edited.take() else { return };
        if def != before {
            self.remember(before);
            self.put_draft(def, cx);
        } else if super::asset_document::is_dirty(&self.path) {
            self.edited = Some(def);
        }
        cx.notify();
    }

    fn remember(&mut self, before: AnimGraphDef) {
        self.undo.push(before);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// The open place and the selection go by name: after an edit the ones that are gone
    /// are given up, a node or a state that only changed its name is followed.
    fn follow_names(&mut self, before: &AnimGraphDef, after: &AnimGraphDef) {
        let names = |place: &Place, def: &AnimGraphDef| -> Vec<String> {
            match &place.inside {
                Inside::Machine(_) => place.states(def).map(|m| m.states.iter().map(|s| s.name.clone()).collect()).unwrap_or_default(),
                _ => place.graph(def).map(|g| g.nodes.iter().map(|n| n.name.clone()).collect()).unwrap_or_default(),
            }
        };
        for (_, place) in self.place.clone().trail() {
            let (old, new) = (names(&place, before), names(&place, after));
            if old.len() != new.len() {
                continue;
            }
            let changed: Vec<(&String, &String)> = old.iter().zip(&new).filter(|(old, new)| old != new).collect();
            if let [(old, new)] = changed[..] {
                self.place = self.place.renamed(&place, old, new);
                if let Selection::Nodes(chosen) | Selection::States(chosen) = &mut self.selection {
                    chosen.iter_mut().filter(|name| *name == old).for_each(|name| name.clone_from(new));
                }
            }
        }
        self.keep_valid(after);
    }

    /// Lets go of what is not in the definition any more.
    fn keep_valid(&mut self, def: &AnimGraphDef) {
        let place = self.place.nearest(def);
        if place != self.place {
            self.place = place;
            self.selection = Selection::Nothing;
        }
        let graph = self.place.graph(def);
        let machine = self.place.states(def);
        let holds = match &self.selection {
            Selection::Nothing => true,
            Selection::Nodes(names) => names.iter().all(|name| graph.is_some_and(|g| g.node(name).is_some())),
            Selection::States(names) => names.iter().all(|name| machine.is_some_and(|m| m.state(name).is_some())),
            Selection::Transition(index) => machine.is_some_and(|m| *index < m.transitions.len()),
            Selection::Point(index) => match self.place.motion(def) {
                Some(Motion::BlendSpace1D { points, .. }) => *index < points.len(),
                Some(Motion::BlendSpace2D { points, .. }) => *index < points.len(),
                _ => false,
            },
            Selection::Comment(index) => graph.is_some_and(|g| *index < g.comments.len()),
            Selection::Param(index) => *index < def.parameters.len(),
            Selection::Clip(index) => *index < def.clips.len(),
            Selection::MotionSet(index) => *index < def.motion_sets.len(),
        };
        if !holds {
            self.selection = Selection::Nothing;
        }
    }

    /// Adds the animations of a file of the Content that the graph does not have, and chooses
    /// the first one.
    pub fn add_clips(&mut self, file: &str, cx: &mut Context<Self>) {
        fn told(reason: String, cx: &mut App) {
            Toast::warning(tr("No clips added")).text(reason).show(cx);
        }
        let Some(model) = self.def().filter(|_| self.is_graph).map(|def| def.model.clone()) else { return };
        let read = match clip_files(&model, file, cx) {
            Ok(read) => read,
            Err(reason) => return told(reason, cx),
        };
        let file = file.to_owned();
        cx.spawn(async move |this, cx| {
            let files = cx.background_executor().spawn(async move { read() }).await;
            let _ = this.update(cx, |this, cx| {
                // Closed in the meantime: the game would play a draft that nobody sees.
                let open = Workspace::try_global(cx).is_some_and(|workspace| workspace.read(cx).documents().iter().any(|doc| doc.key() == this.path));
                if !open {
                    return;
                }
                // The clips were compared with the skeleton of another character.
                if this.def().is_some_and(|def| def.model != model) {
                    return this.add_clips(&file, cx);
                }
                let first = this.def().map_or(0, |def| def.clips.len());
                match this.try_edit(|def| anim_edit::add_clips(def, &files?, Default::default()), cx) {
                    Some(_) => this.select(Selection::Clip(first), cx),
                    // The warning says it, and the Inspector shows something else.
                    None => told(this.refused.take().unwrap_or_default(), cx),
                }
            });
        })
        .detach();
    }

    /// Deletes what is chosen.
    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let (place, selection) = (self.place.clone(), self.selection.clone());
        let gone = || "This graph is not there any more.".to_owned();
        let done = self.try_edit(
            |def| match &selection {
                Selection::Nothing => Ok(()),
                Selection::Nodes(names) => anim_edit::remove_nodes(def, &place, names),
                Selection::States(names) => anim_edit::remove_states(place.states_mut(def).ok_or_else(gone)?, names),
                Selection::Transition(index) => {
                    let machine = place.states_mut(def).ok_or_else(gone)?;
                    if *index < machine.transitions.len() {
                        machine.transitions.remove(*index);
                    }
                    Ok(())
                }
                Selection::Point(index) => super::anim_canvas::remove_point(place.motion_mut(def).ok_or_else(gone)?, *index),
                Selection::Comment(index) => {
                    let graph = place.graph_mut(def).ok_or_else(gone)?;
                    if *index < graph.comments.len() {
                        graph.comments.remove(*index);
                    }
                    Ok(())
                }
                Selection::Param(index) => anim_edit::remove_param(def, *index),
                Selection::Clip(index) => anim_edit::remove_clip(def, *index),
                Selection::MotionSet(index) => anim_edit::remove_motion_set(def, *index),
            },
            cx,
        );
        if done.is_some() {
            self.select(Selection::Nothing, cx);
        }
    }

    fn forget_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.hold = None;
        self.selection = Selection::Nothing;
        self.refused = None;
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.step_history(true, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.step_history(false, cx);
    }

    fn step_history(&mut self, back: bool, cx: &mut Context<Self>) {
        let Some(now) = self.def().cloned() else { return };
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some(def) = from.pop() else { return };
        self.selection = std::mem::take(&mut self.selection).followed(&now, &def);
        to.push(now);
        self.keep_valid(&def);
        self.refused = None;
        // Back to what is in the file: nothing to save.
        if self.on_disk(cx).as_ref() == Some(&def) {
            super::asset_document::discard_draft(&self.path);
            self.edited = None;
            self.stop_trying(cx);
            self.saved = Some((def, Instant::now()));
            Workspace::global(cx).update(cx, |_, cx| cx.notify());
            cx.notify();
            return;
        }
        self.put_draft(def, cx);
    }

    fn put_draft(&mut self, def: AnimGraphDef, cx: &mut Context<Self>) {
        self.try_out(&def, cx);
        match def.to_ron() {
            Ok(text) => super::asset_document::set_draft(&self.path, text),
            Err(err) => self.error = Some(err),
        }
        self.edited = Some(def);
        Workspace::global(cx).update(cx, |_, cx| cx.notify());
        cx.notify();
    }
}

/// What every panel of the animation editor has: a name, a title, no close button.
macro_rules! anim_panel {
    ($ty:ty, $name:expr, $title:expr) => {
        impl EventEmitter<PanelEvent> for $ty {}

        impl Focusable for $ty {
            fn focus_handle(&self, _: &App) -> FocusHandle {
                self.focus.clone()
            }
        }

        impl gpui_component::dock::Panel for $ty {
            fn tab_name(&self, _: &App) -> Option<SharedString> {
                Some(tr($title))
            }

            fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                tr($title)
            }

            fn inner_padding(&self, _: &App) -> bool {
                false
            }
        }

        impl BasePanel for $ty {
            fn panel_name(&self) -> &'static str {
                $name
            }

            fn closable(&self, _: &App) -> bool {
                false
            }
        }
    };
}

pub(super) use anim_panel;

// ---------------------------------------------------------------------------
// Preview

pub struct AnimPreviewPanel {
    focus: FocusHandle,
    session: Entity<AnimSession>,
    timeline: Option<(Entity<SliderState>, f32, Subscription)>,
    scrubbing: bool,
    drag: Option<Point<gpui::Pixels>>,
    _observe: Subscription,
}

impl AnimPreviewPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, timeline: None, scrubbing: false, drag: None, _observe: observe }
    }

    fn timeline(&mut self, duration: f32, time: f32, window: &mut Window, cx: &mut Context<Self>) -> Entity<SliderState> {
        let duration = duration.max(0.01);
        if self.timeline.as_ref().is_none_or(|(_, d, _)| (*d - duration).abs() > 1e-4) {
            let state = cx.new(|_| SliderState::new().min(0.0).max(duration).step(duration / 1000.0).default_value(time.clamp(0.0, duration)));
            let subscription = cx.subscribe(&state, |this, _, event: &SliderEvent, cx| {
                let (value, released) = match event {
                    SliderEvent::Change(v) => (v.start(), false),
                    SliderEvent::Release(v) => (v.start(), true),
                };
                this.scrubbing = !released;
                this.session.update(cx, |s, cx| s.set(json!({ "time": value }), cx));
            });
            self.timeline = Some((state, duration, subscription));
        }
        let state = self.timeline.as_ref().expect("created above").0.clone();
        if !self.scrubbing && (state.read(cx).value().start() - time).abs() > duration / 2000.0 {
            state.update(cx, |s, cx| s.set_value(time.clamp(0.0, duration), window, cx));
        }
        state
    }
}

anim_panel!(AnimPreviewPanel, PREVIEW_NAME, "Preview");

impl Render for AnimPreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stale = self.session.update(cx, |s, cx| {
            s.tick(window, cx);
            std::mem::take(&mut s.stale)
        });
        for image in stale {
            let _ = window.drop_image(image);
        }
        let measured = self.session.clone();
        let session = self.session.read(cx);
        let show = session.show;
        let image = session.image.clone();
        let frame = session.frame.clone();
        let error = session.error.clone();
        let (playing, looping, time, duration, clip) =
            frame.as_ref().map(|f| (f.playing, f.looping, f.time, f.duration, f.clip.clone())).unwrap_or((true, true, 0.0, 0.0, None));
        let state_label = frame
            .as_ref()
            .and_then(|f| f.state.as_ref())
            .map(|s| s.machines.iter().filter(|m| m.weight > 0.01).map(|m| format!("{}: {}", m.path, m.state)).collect::<Vec<_>>().join(" · "))
            .unwrap_or_default();
        let picture: AnyElement = match image {
            Some(image) => img(image).size_full().object_fit(ObjectFit::Contain).into_any_element(),
            None => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgb(ui::TEXT_DIM))
                .child(error.clone().map(SharedString::from).unwrap_or_else(|| tr("Loading the preview…")))
                .into_any_element(),
        };
        let viewport = div()
            .id("anim-preview-image")
            .flex_1()
            .min_h(px(0.))
            .relative()
            .bg(rgb(0x202124))
            .child(
                // How many physical pixels the panel has: the image is rendered at that size.
                gpui::canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        let size = [bounds.size.width, bounds.size.height].map(|side| (f32::from(side) * scale).round().max(0.) as u32);
                        measured.update(cx, |s, _| s.wanted_size = size);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(picture)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, _| {
                    this.drag = Some(event.position);
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                let Some(start) = this.drag else { return };
                if event.pressed_button != Some(MouseButton::Left) {
                    this.drag = None;
                    return;
                }
                let delta = event.position - start;
                this.drag = Some(event.position);
                this.session.update(cx, |s, cx| {
                    s.orbit[0] -= f32::from(delta.x) * 0.4;
                    s.orbit[1] = (s.orbit[1] + f32::from(delta.y) * 0.25).clamp(-30.0, 70.0);
                    let orbit = s.orbit;
                    s.set(json!({ "orbit": orbit }), cx);
                });
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                let dy = f32::from(event.delta.pixel_delta(window.line_height()).y);
                this.session.update(cx, |s, cx| {
                    s.orbit[2] = (s.orbit[2] * (1.0 - dy * 0.002)).clamp(0.8, 12.0);
                    let orbit = s.orbit;
                    s.set(json!({ "orbit": orbit }), cx);
                });
            }));
        let slider = self.timeline(duration, time, window, cx);
        let session = self.session.clone();
        let play = {
            let session = session.clone();
            ui::icon_button("anim-play", if playing { "pause" } else { "play" }, Some(if playing { tr("Pause") } else { tr("Play") }), playing, move |_, _, cx| {
                session.update(cx, |s, cx| s.set(json!({ "playing": !playing }), cx));
            })
        };
        let looping_button = {
            let session = session.clone();
            ui::tool_button("anim-loop", tr("Loop"), looping, move |_, _, cx| {
                session.update(cx, |s, cx| s.set(json!({ "looping": !looping }), cx));
            })
        };
        let restart = {
            let session = session.clone();
            ui::icon_button("anim-restart", "restart", Some(tr("Restart")), false, move |_, _, cx| {
                session.update(cx, |s, cx| s.set(json!({ "restart": true, "playing": true }), cx));
            })
        };
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .child(play)
            .child(restart)
            .child(looping_button)
            .child(preview_show_menu(session, show))
            .child(div().w(px(110.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{time:.2} / {duration:.2} s")))
            .child(div().flex_1().min_w(px(120.)).child(Slider::new(&slider)))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0x4fc3a1))
                    .child(clip.map(|c| SharedString::from(trf("Clip: {clip}", &[("clip", &c)]))).unwrap_or_else(|| tr("Whole graph"))),
            );
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::DARK_BG))
            .text_color(rgb(ui::TEXT))
            .child(viewport)
            .child(toolbar)
            .child(div().px_2().pb_1().bg(rgb(ui::HEADER_BG)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(state_label))
    }
}

// ---------------------------------------------------------------------------
// Clips

pub struct AnimClipsPanel {
    focus: FocusHandle,
    session: Entity<AnimSession>,
    _observe: Subscription,
}

impl AnimClipsPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, _observe: observe }
    }
}

anim_panel!(AnimClipsPanel, CLIPS_NAME, "Clips");

/// The "Show" menu of the preview.
fn preview_show_menu(session: Entity<AnimSession>, show: PreviewShow) -> impl IntoElement {
    show_menu(show, move |show, cx| {
        session.update(cx, |s, cx| {
            s.show = show;
            s.set(json!({ "show": show }), cx);
        });
    })
}

/// What the studio draws: the mesh, the bones.
pub fn show_menu(show: PreviewShow, set: impl Fn(PreviewShow, &mut App) + Clone + 'static) -> impl IntoElement {
    type Field = fn(&mut PreviewShow) -> &mut bool;
    const ITEMS: [(&str, Field); 4] = [
        ("Mesh", |show| &mut show.mesh),
        ("Skeleton", |show| &mut show.skeleton),
        ("Bone Names", |show| &mut show.bone_names),
        ("Root Motion", |show| &mut show.root_motion),
    ];
    Button::new("anim-show").icon(crate::icons::component("show")).label(tr("Show ▾")).xsmall().dropdown_menu(move |mut menu, _, _| {
        for (label, field) in ITEMS {
            let mut changed = show;
            let on = *field(&mut changed);
            *field(&mut changed) = !on;
            let set = set.clone();
            menu = menu.item(PopupMenuItem::new(tr(label)).checked(on).on_click(move |_, _, cx| set(changed, cx)));
        }
        menu
    })
}

// ---------------------------------------------------------------------------
// Skeleton

pub struct AnimSkeletonPanel {
    focus: FocusHandle,
    session: Entity<AnimSession>,
    collapsed: HashSet<usize>,
    _observe: Subscription,
}

impl AnimSkeletonPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, collapsed: HashSet::new(), _observe: observe }
    }
}

anim_panel!(AnimSkeletonPanel, SKELETON_NAME, "Skeleton");

impl Render for AnimSkeletonPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |s, cx| s.tick(window, cx));
        let session = self.session.read(cx);
        let selected = session.bone.clone();
        let bones = session.info.as_ref().map(|info| info.bones.clone()).unwrap_or_default();
        let mut list = div().flex().flex_col();
        if bones.is_empty() {
            list = list.child(dim(tr("Loading…")));
        }
        // Parents always come before their children.
        let mut depth = vec![0usize; bones.len()];
        let mut hidden = vec![false; bones.len()];
        let mut has_children = vec![false; bones.len()];
        for (_, parent) in &bones {
            if let Some(parent) = parent {
                has_children[*parent] = true;
            }
        }
        for (index, (name, parent)) in bones.into_iter().enumerate() {
            if let Some(parent) = parent {
                depth[index] = depth[parent] + 1;
                hidden[index] = hidden[parent] || self.collapsed.contains(&parent);
            }
            if hidden[index] {
                continue;
            }
            let active = selected.as_deref() == Some(name.as_str());
            let arrow = match (has_children[index], self.collapsed.contains(&index)) {
                (false, _) => "",
                (true, true) => "▸",
                (true, false) => "▾",
            };
            let session = self.session.clone();
            let label = name.clone();
            list = list.child(
                div()
                    .id(("anim-bone", index))
                    .flex()
                    .items_center()
                    .pl(px(6. + depth[index] as f32 * 8.))
                    .py(px(2.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(0x1d3d5e)))
                    .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                    .child(div().id(("anim-bone-toggle", index)).w(px(14.)).text_xs().text_color(rgb(ui::TEXT_DIM)).child(arrow).on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !this.collapsed.remove(&index) {
                                this.collapsed.insert(index);
                            }
                            cx.notify();
                        },
                    )))
                    .child(div().text_sm().whitespace_nowrap().child(label))
                    .on_click(move |_, _, cx| {
                        // A second click clears the selection.
                        let name = if active { String::new() } else { name.clone() };
                        session.update(cx, |s, cx| {
                            s.bone = (!name.is_empty()).then(|| name.clone());
                            s.set(json!({ "bone": name }), cx);
                        });
                    }),
            );
        }
        div().track_focus(&self.focus).id("anim-skeleton").size_full().overflow_scrollbar().bg(rgb(ui::PANEL_BG)).text_color(rgb(ui::TEXT)).child(list)
    }
}

/// A starting graph for a glTF: a state machine with one clip per state.
fn starter_graph(model: &str, info: &GraphInfo) -> AnimGraphDef {
    let clips: Vec<ClipDef> = info.clips.iter().map(|c| ClipDef { name: c.name.clone(), source: c.source.clone(), ..Default::default() }).collect();
    let states: Vec<StateDef> = clips.iter().map(|c| StateDef { name: c.name.clone(), motion: Motion::Clip(c.name.clone()), ..Default::default() }).collect();
    let machine = StateMachineDef { default_state: states.first().map(|s| s.name.clone()).unwrap_or_default(), states, transitions: Vec::new() };
    let node = oxide_protocol::animation::PoseNode { name: "Body".into(), at: None, node: oxide_protocol::animation::NodeKind::StateMachine(machine) };
    let graph = oxide_protocol::animation::PoseGraph { nodes: vec![node], output: "Body".into(), comments: Vec::new() };
    AnimGraphDef { model: model.to_owned(), clips, graph, ..Default::default() }
}

/// A row of the list of the clips.
#[derive(Debug, Default, PartialEq)]
struct ClipRow {
    name: String,
    looping: bool,
    root_motion: bool,
    retarget: bool,
    events: usize,
    /// Seconds, and metres that the root covers: not known until the game has the clip.
    measured: Option<(f32, f32)>,
}

/// The clips of the graph as it is edited: the game keeps the last version without errors, and
/// tells only how long they are. Those of a glTF are all from the game.
fn clip_rows(def: Option<&AnimGraphDef>, info: &GraphInfo) -> Vec<ClipRow> {
    let Some(def) = def else {
        let row = |clip: &ClipInfo| ClipRow {
            name: clip.name.clone(),
            looping: clip.looping,
            root_motion: clip.root_motion,
            retarget: clip.retargeted,
            events: clip.events.len(),
            measured: Some((clip.duration, clip.root_distance)),
        };
        return info.clips.iter().map(row).collect();
    };
    let measured: HashMap<&str, (f32, f32)> = info.clips.iter().map(|clip| (clip.name.as_str(), (clip.duration, clip.root_distance))).collect();
    let row = |clip: &ClipDef| ClipRow {
        name: clip.name.clone(),
        looping: clip.looping,
        root_motion: clip.root_motion,
        retarget: clip.retarget,
        events: clip.events.len(),
        measured: measured.get(clip.name.as_str()).copied(),
    };
    def.clips.iter().map(row).collect()
}

impl AnimClipsPanel {
    /// Chooses a file whose animations go in the graph; it can be dropped here too.
    fn add_clips_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let fallback = crate::asset_picker::Fallback {
            label: tr("+ Clips"),
            picture: div().size(px(22.)).flex_none().flex().items_center().justify_center().child(crate::icons::icon("animation", 0x4fc3a1, 13.)).into_any_element(),
            hint: tr("Add the animations of a model or of an animation file. You can also drop the file on this list"),
        };
        let session = self.session.downgrade();
        let pick = move |file: String, _: &mut Window, cx: &mut App| {
            let _ = session.update(cx, |s, cx| s.add_clips(&file, cx));
        };
        let id = format!("{}|anim-add-clips", cx.entity_id());
        crate::asset_picker::field_only(id, "", vec![oxide_project::AssetKind::Gltf], Some(has_animations), Some(fallback), pick, cx)
    }
}

impl Render for AnimClipsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |s, cx| s.tick(window, cx));
        let add_clips = self.session.read(cx).is_graph.then(|| self.add_clips_field(cx));
        let session = self.session.read(cx);
        let current = session.frame.as_ref().and_then(|f| f.clip.clone());
        let info = session.info.clone();
        let is_graph = session.is_graph;
        let path = session.path.clone();
        let mut list = div().flex().flex_col();
        if is_graph {
            let s = self.session.clone();
            let active = current.is_none();
            list = list.child(
                div()
                    .id("anim-clip-machine")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py(px(4.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(0x1d3d5e)))
                    .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                    .child(crate::icons::icon("animation", 0x4fc3a1, 13.))
                    .child(div().text_sm().child(tr("Whole Graph")))
                    .on_click(move |_, _, cx| s.update(cx, |s, cx| s.set(json!({ "clip": "", "playing": true }), cx))),
            );
        }
        match &info {
            None => list = list.child(dim(tr("Loading…"))),
            Some(info) => {
                let rows = clip_rows(session.def().filter(|_| is_graph), info);
                if rows.is_empty() && !info.ready {
                    list = list.child(dim(tr("Loading…")));
                }
                for (index, clip) in rows.into_iter().enumerate() {
                    let active = current.as_deref() == Some(clip.name.as_str());
                    // The one in the Inspector, which does not play when it was just added.
                    let chosen = is_graph && session.selection == Selection::Clip(index);
                    let name = clip.name.clone();
                    let s = self.session.clone();
                    let mut flags = Vec::new();
                    if clip.looping {
                        flags.push("loop".to_owned());
                    }
                    if clip.root_motion {
                        flags.push(clip.measured.map_or_else(|| "root motion".to_owned(), |(_, distance)| format!("root motion {distance:.2} m")));
                    }
                    if clip.retarget {
                        flags.push("retarget".to_owned());
                    }
                    if clip.events > 0 {
                        flags.push(match clip.events {
                            1 => "1 event".to_string(),
                            count => format!("{count} events"),
                        });
                    }
                    // One that the game cannot play yet is only chosen, to see what is wrong.
                    let known = clip.measured.is_some();
                    list = list.child(
                        div()
                            .id(("anim-clip", index))
                            .flex()
                            .flex_col()
                            .px_2()
                            .py(px(3.))
                            .cursor_pointer()
                            .when(chosen, |d| d.bg(rgb(ui::ROW_HOVER)))
                            .when(active, |d| d.bg(rgb(0x1d3d5e)))
                            .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().flex_1().text_sm().overflow_hidden().text_ellipsis().child(clip.name))
                                    .children(clip.measured.map(|(seconds, _)| div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{seconds:.2} s")))),
                            )
                            .when(!flags.is_empty(), |d| d.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(flags.join(" · "))))
                            .on_click(move |_, _, cx| {
                                s.update(cx, |s, cx| {
                                    if known {
                                        s.set(json!({ "clip": name, "playing": true, "time": serde_json::Value::Null }), cx);
                                    }
                                    let index = s.def().filter(|_| s.is_graph).and_then(|def| def.clips.iter().position(|clip| clip.name == name));
                                    if let Some(index) = index {
                                        s.select(Selection::Clip(index), cx);
                                    }
                                })
                            }),
                    );
                }
                list = list.children(add_clips.map(|field| div().px_2().py_1().flex().child(field)));
                // What motion matching searches.
                if let Some(def) = session.def().filter(|_| is_graph) {
                    list = list.child(section(tr("Motion Sets")));
                    for (index, set) in def.motion_sets.iter().enumerate() {
                        let s = self.session.clone();
                        let size = info.motion_sets.iter().find(|size| size.name == set.name);
                        let told = size.map_or_else(
                            || trf("{count} clips", &[("count", &set.clips.len())]),
                            |size| trf("{seconds} s · {poses} poses", &[("seconds", &format!("{:.0}", size.seconds)), ("poses", &size.poses)]),
                        );
                        list = list.child(
                            div()
                                .id(("anim-motion-set", index))
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .py(px(3.))
                                .cursor_pointer()
                                .when(session.selection == Selection::MotionSet(index), |d| d.bg(rgb(0x1d3d5e)))
                                .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                                .child(crate::icons::icon("motion-set", 0x4fc3a1, 13.))
                                .child(div().flex_1().text_sm().overflow_hidden().text_ellipsis().child(set.name.clone()))
                                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(told))
                                .on_click(move |_, _, cx| s.update(cx, |s, cx| s.select(Selection::MotionSet(index), cx))),
                        );
                    }
                    let s = self.session.clone();
                    let add = ui::tool_button("anim-add-motion-set", tr("+ Motion Set"), false, move |_, _, cx| {
                        s.update(cx, |s, cx| {
                            if let Some(index) = s.try_edit(|def| Ok(anim_edit::add_motion_set(def)), cx) {
                                s.select(Selection::MotionSet(index), cx);
                            }
                        })
                    });
                    let add = ui::with_tooltip("anim-add-motion-set-tip", add, tr("The recorded movement that a Motion Matching node searches: start from all the clips, then take out what does not belong"));
                    list = list.child(div().px_2().py_1().flex().child(add));
                }
                for err in &info.errors {
                    list = list.child(div().p_2().text_xs().text_color(rgb(ui::ERROR)).child(err.clone()));
                }
                if !is_graph && info.ready {
                    let info = info.clone();
                    let model = path.clone();
                    list = list.child(div().p_2().child(ui::tool_button("anim-create-graph", tr("+ Create Animation Graph"), false, move |_, _, cx| {
                        let target = format!("{}.oxanim", model.rsplit_once('.').map_or(model.as_str(), |(stem, _)| stem));
                        let def = starter_graph(&model, &info);
                        let Some(client) = Session::global(cx).read(cx).client() else { return };
                        let target_for_open = target.clone();
                        cx.spawn(async move |cx| {
                            let result = cx
                                .background_executor()
                                .spawn(async move { client.call(methods::SAVE_GRAPH, Some(json!({ "path": target, "graph": def }))) })
                                .await;
                            let _ = cx.update(|cx| match result {
                                Ok(_) => log(crate::log::Level::Info, trf("Animation graph created: Content/{path}", &[("path", &target_for_open)]).to_string(), cx),
                                Err(err) => log(crate::log::Level::Error, format!("{err:#}"), cx),
                            });
                        })
                        .detach();
                    })));
                }
            }
        }
        div()
            .track_focus(&self.focus)
            .id("anim-clips")
            .size_full()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .when(is_graph, |d| {
                d.key_context("AnimGraph")
                    .on_action(cx.listener(|this, _: &crate::actions::Undo, _, cx| this.session.update(cx, |s, cx| s.undo(cx))))
                    .on_action(cx.listener(|this, _: &crate::actions::Redo, _, cx| this.session.update(cx, |s, cx| s.redo(cx))))
                    .on_action(cx.listener(|this, _: &crate::actions::Delete, _, cx| this.session.update(cx, |s, cx| s.delete_selected(cx))))
                    .on_action(cx.listener(|this, _: &crate::actions::SaveScene, _, cx| this.session.update(cx, |s, cx| s.save(cx))))
                    .drag_over::<DraggedAsset>(|style, asset, _, _| {
                        let color = if asset.kind == oxide_project::AssetKind::Gltf { ui::ACCENT } else { ui::ERROR };
                        style.border_2().border_color(rgb(color)).bg(ui::with_alpha(color, 0.08))
                    })
                    .on_drop(cx.listener(|this, asset: &DraggedAsset, _, cx| this.session.update(cx, |s, cx| s.add_clips(&asset.path, cx))))
            })
            .child(div().id("anim-clips-list").size_full().overflow_y_scrollbar().child(list))
    }
}

// ---------------------------------------------------------------------------
// State Machine

/// The state machines as tables: the same file as the drawn graph.
pub struct AnimGraphPanel {
    focus: FocusHandle,
    session: Entity<AnimSession>,
    sliders: ParamSliders,
    _observe: Subscription,
}

impl ParamTarget for AnimGraphPanel {
    fn sliders(&mut self) -> &mut ParamSliders {
        &mut self.sliders
    }

    fn send_param(&mut self, name: &str, value: Value, cx: &mut Context<Self>) {
        let mut params = serde_json::Map::new();
        params.insert(name.to_owned(), value);
        self.session.update(cx, |s, cx| s.set_params(params, cx));
    }

    fn points_from_character(&self, cx: &App) -> bool {
        self.session.read(cx).watch.is_none()
    }
}

impl AnimGraphPanel {
    fn new(path: String, cx: &mut Context<Self>) -> Self {
        let session = AnimSession::get(&path, cx);
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { focus: cx.focus_handle(), session, sliders: ParamSliders::default(), _observe: observe }
    }
}

anim_panel!(AnimGraphPanel, GRAPH_NAME, "State Machine");

/// A dropdown menu: its label and the items with their value.
fn choice<T: Clone + 'static>(id: impl Into<gpui::ElementId>, label: String, items: Vec<(SharedString, T)>, on_pick: impl Fn(T, &mut App) + Clone + 'static) -> impl IntoElement {
    Button::new(id).label(SharedString::from(format!("{label} ▾"))).xsmall().dropdown_menu(move |mut menu, _, _| {
        for (label, value) in &items {
            let (value, pick) = (value.clone(), on_pick.clone());
            menu = menu.item(PopupMenuItem::new(label.clone()).on_click(move |_, _, cx| pick(value.clone(), cx)));
        }
        menu.scrollable(true)
    })
}

impl Render for AnimGraphPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.session.update(cx, |s, cx| s.tick(window, cx));
        let session = self.session.read(cx);
        let def = session.def().cloned();
        let info = session.info.clone();
        let state = session.state().cloned();
        let dirty = super::asset_document::is_dirty(&session.path);
        let (place, selection) = (session.place.clone(), session.selection.clone());
        let is_graph = session.is_graph;
        let refused = session.refused.clone().filter(|text| !text.is_empty());
        let (can_undo, can_redo) = (session.can_undo(), session.can_redo());
        let mut body = div().flex().flex_col();
        let Some(def) = def else {
            return div().track_focus(&self.focus).size_full().bg(rgb(ui::PANEL_BG)).child(dim(tr("Loading…"))).into_any_element();
        };
        // Saving.
        if is_graph {
            let save = self.session.clone();
            let revert = self.session.clone();
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .bg(rgb(ui::HEADER_BG))
                    .child(ui::tool_button("anim-save", tr("Save"), dirty, move |_, _, cx| save.update(cx, |s, cx| s.save(cx))).when(!dirty, |d| d.opacity(0.5)))
                    .child(ui::tool_button("anim-revert", tr("Revert"), false, move |_, _, cx| revert.update(cx, |s, cx| s.revert(cx))).when(!dirty, |d| d.opacity(0.5)))
                    .child(ui::tool_button("anim-undo", tr("Undo"), false, cx.listener(|this, _, _, cx| this.session.update(cx, |s, cx| s.undo(cx)))).when(!can_undo, |d| d.opacity(0.5)))
                    .child(ui::tool_button("anim-redo", tr("Redo"), false, cx.listener(|this, _, _, cx| this.session.update(cx, |s, cx| s.redo(cx)))).when(!can_redo, |d| d.opacity(0.5)))
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(rgb(if dirty { ui::WARN } else { ui::TEXT_DIM })).child(if dirty { tr("● Unsaved changes") } else { tr("Saved") })),
            );
        }
        if let Some(info) = &info {
            for err in &info.errors {
                body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::ERROR)).child(err.clone()));
            }
        }
        if let Some(reason) = refused {
            body = body.child(div().px_2().pt_1().text_xs().text_color(rgb(ui::WARN)).child(reason));
        }
        // Parameters: a click opens them in the Inspector.
        if is_graph {
            let add = self.session.clone();
            let mut chips = div().flex().flex_wrap().gap_1().px_2();
            for (index, param) in def.parameters.iter().enumerate() {
                let s = self.session.clone();
                let selected = selection == Selection::Param(index);
                chips = chips.child(ui::tool_button(("anim-param", index), format!("{} · {}", param.name, param.default.kind()), selected, move |_, _, cx| {
                    s.update(cx, |s, cx| s.select(Selection::Param(index), cx))
                }));
            }
            let kinds = vec![(tr("Number"), ParamValue::Float(0.0)), (tr("On or off"), ParamValue::Bool(false)), (tr("Trigger"), ParamValue::Trigger), (tr("Target"), ParamValue::Target)];
            chips = chips.child(choice("anim-add-param", tr("+ Parameter").to_string(), kinds, move |value, cx| {
                add.update(cx, |s, cx| {
                    if let Some(index) = s.try_edit(|def| Ok(anim_edit::add_param(def, value)), cx) {
                        s.select(Selection::Param(index), cx);
                    }
                })
            }));
            body = body.child(section(tr("Parameters"))).child(chips);
        }
        // Live parameters.
        if let Some(state) = &state {
            body = body.child(section(tr("Parameters (live)"))).child(div().px_2().child(params_view(self, &state.params, info.as_ref(), window, cx)));
        }
        // The state machines, wherever they are.
        let machines: Vec<Place> = def.machines().into_iter().map(|(path, name, _)| Place::machine(path, name)).collect();
        // The one that is open in the graph, or that holds what is open; otherwise the first.
        let open = place.trail().into_iter().rev().map(|(_, place)| place).find(|place| matches!(place.inside, Inside::Machine(_)) && place.exists(&def));
        let Some(open) = open.or_else(|| machines.first().cloned()) else {
            body = body.child(dim(tr("This graph has no state machine. Add one in the Graph tab.")));
            return div().track_focus(&self.focus).size_full().bg(rgb(ui::PANEL_BG)).text_color(rgb(ui::TEXT)).child(body).into_any_element();
        };
        let live_of = |place: &Place| state.as_ref().and_then(|st| st.machines.iter().find(|m| m.path == place.text())).cloned();
        let mut tabs = div().flex().flex_wrap().gap_1().px_2().pt_2();
        for (index, machine) in machines.iter().enumerate() {
            let s = self.session.clone();
            let label = match live_of(machine) {
                Some(live) => format!("{} {:.0}%", machine.text(), live.weight * 100.0),
                None => machine.text(),
            };
            let to = machine.clone();
            tabs = tabs.child(ui::tool_button(("anim-machine", index), label, *machine == open, move |_, _, cx| s.update(cx, |s, cx| s.go(to.clone(), cx))));
        }
        body = body.child(section(tr("State Machines"))).child(tabs);
        let Some(machine) = open.states(&def).cloned() else {
            return div().track_focus(&self.focus).size_full().bg(rgb(ui::PANEL_BG)).child(body).into_any_element();
        };
        let live = live_of(&open);
        if let Some(live) = &live {
            body = body.child(machine_view(live));
        }
        let here = place == open;
        // What is chosen here opens the machine in the graph too.
        let choose = {
            let (session, open) = (self.session.clone(), open.clone());
            move |selection: Selection, cx: &mut App| {
                session.update(cx, |s, cx| {
                    s.go(open.clone(), cx);
                    s.select(selection, cx);
                })
            }
        };
        // States.
        body = body.child(section(tr("States")));
        for (si, st) in machine.states.iter().enumerate() {
            let current = live.as_ref().is_some_and(|l| l.state == st.name);
            let fading = live.as_ref().and_then(|l| l.fading.iter().find(|(n, _)| *n == st.name).map(|(_, w)| *w));
            let selected = here && matches!(&selection, Selection::States(names) if names.contains(&st.name));
            let (choose, name) = (choose.clone(), st.name.clone());
            body = body.child(
                div()
                    .id(("anim-state", si))
                    .flex()
                    .items_center()
                    .gap_2()
                    .mx_2()
                    .px_2()
                    .py(px(3.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(if selected { 0xffffff } else if current { ui::ACCENT } else { 0x2c2c2c }))
                    .bg(rgb(if current { 0x1d3d5e } else { 0x2a2a2a }))
                    .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                    .child(div().w(px(12.)).text_color(rgb(if current { ui::OK } else { ui::TEXT_DIM })).child(if current { "●" } else if st.name == machine.default_state { "◦" } else { "" }))
                    .child(div().w(px(110.)).text_sm().overflow_hidden().text_ellipsis().child(st.name.clone()))
                    .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().child(motion_label(&st.motion)))
                    .when_some(fading, |d, w| d.child(div().text_xs().text_color(rgb(ui::WARN)).child(format!("↘ {:.0}%", w * 100.0))))
                    .on_click(move |_, _, cx| choose(Selection::States(vec![name.clone()]), cx)),
            );
        }
        if is_graph {
            let (session, open, choose) = (self.session.clone(), open.clone(), choose.clone());
            let clip = def.clips.first().map(|clip| clip.name.clone()).unwrap_or_default();
            body = body.child(div().px_2().pt_1().flex().child(ui::tool_button("anim-add-state", tr("+ State"), false, move |_, _, cx| {
                let edit = |def: &mut AnimGraphDef| {
                    let machine = open.states_mut(def).ok_or_else(String::new)?;
                    Ok(anim_edit::add_state(machine, "New State", Motion::Clip(clip.clone()), None))
                };
                if let Some(name) = session.update(cx, |s, cx| s.try_edit(edit, cx)) {
                    choose(Selection::States(vec![name]), cx);
                }
            })));
        }
        // Transitions.
        body = body.child(section(tr("Transitions")));
        for (ti, t) in machine.transitions.iter().enumerate() {
            let selected = here && selection == Selection::Transition(ti);
            let fired = live.as_ref().and_then(|l| l.transition).is_some_and(|(index, ago)| index == ti && ago < 1.0);
            let choose = choose.clone();
            body = body.child(
                div()
                    .id(("anim-transition", ti))
                    .flex()
                    .items_center()
                    .gap_2()
                    .mx_2()
                    .px_2()
                    .py(px(2.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(if selected { 0xffffff } else if fired { ui::OK } else { 0x2c2c2c }))
                    .hover(|d| d.bg(rgb(ui::ROW_HOVER)))
                    .child(div().w(px(170.)).text_xs().overflow_hidden().text_ellipsis().child(format!("{} → {}", if t.from == ANY_STATE { tr("Any state").to_string() } else { t.from.clone() }, t.to)))
                    .child(div().flex_1().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().child(transition_label(t)))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(format!("{:.2} s", t.duration)))
                    .on_click(move |_, _, cx| choose(Selection::Transition(ti), cx)),
            );
        }
        if is_graph && machine.states.len() > 1 {
            let from = match &selection {
                Selection::States(names) if here && names.len() == 1 => machine.states.iter().position(|s| s.name == names[0]).unwrap_or(0),
                _ => 0,
            };
            let to = machine.states[(from + 1) % machine.states.len()].name.clone();
            let from = machine.states[from].name.clone();
            let (session, open) = (self.session.clone(), open.clone());
            body = body.child(div().px_2().pt_1().flex().child(ui::tool_button("anim-add-transition", tr("+ Transition"), false, move |_, _, cx| {
                let edit = |def: &mut AnimGraphDef| anim_edit::add_transition(open.states_mut(def).ok_or_else(String::new)?, &from, &to);
                if let Some(index) = session.update(cx, |s, cx| s.try_edit(edit, cx)) {
                    choose(Selection::Transition(index), cx);
                }
            })));
        }
        body = body.child(dim(tr("What is chosen is edited in the Inspector.")));
        div()
            .track_focus(&self.focus)
            .key_context("AnimGraph")
            .on_action(cx.listener(|this, _: &crate::actions::Undo, _, cx| this.session.update(cx, |s, cx| s.undo(cx))))
            .on_action(cx.listener(|this, _: &crate::actions::Redo, _, cx| this.session.update(cx, |s, cx| s.redo(cx))))
            .on_action(cx.listener(|this, _: &crate::actions::Delete, _, cx| this.session.update(cx, |s, cx| s.delete_selected(cx))))
            .on_action(cx.listener(|this, _: &crate::actions::SaveScene, _, cx| this.session.update(cx, |s, cx| s.save(cx))))
            .id("anim-graph")
            .size_full()
            .overflow_y_scrollbar()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(body.pb_4())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(clips: &[&str]) -> AnimGraphDef {
        let clip = |name: &&str| ClipDef { name: name.to_string(), source: format!("a.glb#{name}"), ..Default::default() };
        AnimGraphDef { clips: clips.iter().map(clip).collect(), ..Default::default() }
    }

    #[test]
    fn an_undo_leaves_the_same_clip_chosen() {
        let (all, less) = (def(&["Idle", "Walk", "Wave"]), def(&["Idle", "Wave"]));
        assert_eq!(Selection::Clip(1).followed(&less, &all), Selection::Clip(2));
        assert_eq!(Selection::Clip(2).followed(&all, &less), Selection::Clip(1));
        assert_eq!(Selection::Clip(1).followed(&all, &less), Selection::Nothing);
        assert_eq!(Selection::Clip(1).followed(&less, &def(&["Idle", "Hello"])), Selection::Clip(1), "another name");
    }

    #[test]
    fn the_list_shows_the_clips_of_the_draft() {
        let measured = |name: &str, duration: f32| ClipInfo { name: name.into(), duration, root_distance: 2.0, ..Default::default() };
        // The game still has the version before: "Old" was deleted, "New" was added.
        let info = GraphInfo { clips: vec![measured("Old", 1.0), measured("Walk", 1.5)], ..Default::default() };
        let mut draft = def(&["Walk", "New"]);
        draft.clips[1].retarget = true;
        let rows = clip_rows(Some(&draft), &info);
        assert_eq!(rows.iter().map(|row| (row.name.as_str(), row.measured, row.retarget)).collect::<Vec<_>>(), [("Walk", Some((1.5, 2.0)), false), ("New", None, true)]);
        assert_eq!(clip_rows(None, &info).iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ["Old", "Walk"], "a glTF has no draft");
    }

    #[test]
    fn a_deleted_clip_stops_playing() {
        let plays = |clip: Option<&str>| PreviewFrame { clip: clip.map(str::to_owned), ..Default::default() };
        let def = def(&["Walk"]);
        assert!(plays_a_lost_clip(&plays(Some("Wave")), &def));
        assert!(!plays_a_lost_clip(&plays(Some("Walk")), &def));
        assert!(!plays_a_lost_clip(&plays(None), &def), "the whole graph");
    }

    #[test]
    fn only_the_files_with_animations_are_offered() {
        let record = |clips: usize, settings: Option<bool>| -> oxide_project::AssetRecord {
            let clip = oxide_project::gltf::AnimationInfo { name: "Walk".into(), duration: 1.0, channels: 1 };
            oxide_project::AssetRecord {
                guid: oxide_project::AssetGuid::new(),
                path: "a.glb".into(),
                kind: oxide_project::AssetKind::Gltf,
                size: 0,
                modified: 0,
                hash: String::new(),
                dependencies: Vec::new(),
                missing: Vec::new(),
                texture: None,
                gltf: Some(oxide_project::GltfSettings { animations: settings, ..Default::default() }),
                splat: None,
                animations: vec![clip; clips],
                joints: 0,
            }
        };
        assert!(has_animations(&record(2, None)) && has_animations(&record(1, Some(true))));
        assert!(!has_animations(&record(0, None)), "a rock");
        assert!(!has_animations(&record(2, Some(false))));
    }

    #[test]
    fn the_character_goes_where_the_buttons_say() {
        for (chosen, sent) in [
            ([0.0, 90.0, 0.0], [0.0, 0.0, 0.0]),
            ([1.4, 0.0, -90.0], [1.4, 0.0, -90.0]),
            ([1.4, 90.0, 0.0], [0.0, 1.4, 0.0]),
            ([3.5, 180.0, 0.0], [-3.5, 0.0, 0.0]),
            ([3.5, -90.0, 90.0], [0.0, -3.5, 90.0]),
        ] {
            let got = steer_for_game(chosen);
            assert!(got.iter().zip(sent).all(|(a, b)| (a - b).abs() < 1e-4), "{chosen:?}: {got:?}");
        }
    }
}
