//! Large World: the level seen from above, with what of it is loaded
//! (`docs/large-worlds.md`).
//!
//! - The map: every cell of the level, brighter where there are more objects; the ones that are
//!   loaded in blue, the ones on their way in orange. The circles are what the level is loaded
//!   around, with what the cameras see and, under the pointer, their name; the line is where the
//!   landscape ends. Drag to move, wheel to zoom, a click takes the camera there; the other
//!   button has a menu for that place: play from it, add something, select what stands in the
//!   square, keep it loaded. In the corner, the zoom, the way back to the camera, and whether
//!   the Player Starts are shown.
//! - Below it, the settings of the level (`LargeWorld`), as in Details.
//!
//! The map comes from the game (`oxide.mosaic.state`), twice a second while the panel is drawn;
//! where the cameras are, ten times.

use super::{DetailsPanel, PanelKind, bounds_tracker, panel_presentation};
use crate::context_menu::{self, ContextMenu};
use crate::i18n::{tr, trf, tr_dyn};
use crate::session::{Session, Spot};
use crate::settings::Settings;
use crate::ui;
use gpui::{App, Bounds, Context, CursorStyle, Entity, FocusHandle, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Render, ScrollEvent, SharedString, Window, canvas, div, fill, point, prelude::*, px, rgb, rgba, size};
use gpui_component::dock::BasePanel;
use gpui_component::scroll::ScrollableElement as _;
use oxide_protocol::mosaic::{CellPhase, CellState, GoTo, KeepLoaded, LoadedAround, WorldState, WorldStateParams, methods};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The component that makes a level a large world.
pub const COMPONENT: &str = "oxide_runtime::mosaic::LargeWorld";

/// How often the map is read from the game.
const REFRESH: Duration = Duration::from_millis(500);
/// How often only the cameras are.
const FOLLOW: Duration = Duration::from_millis(100);
/// How near the pointer is to a camera to be on it, in pixels.
const ON_IT: f32 = 12.0;
/// How much a press on the zoom buttons is.
const ZOOM_STEP: f32 = 0.7;

const LOADED: u32 = 0x3d9bff;
const ARRIVING: u32 = 0xffa940;
const AWAY: u32 = 0x5a6472;
const KEPT: u32 = 0x5fd38d;

pub struct LargeWorldPanel {
    focus: FocusHandle,
    settings: Entity<DetailsPanel>,
    state: Option<Rc<WorldState>>,
    in_flight: bool,
    last: Option<Instant>,
    /// When all of the map was read.
    last_map: Option<Instant>,
    /// Where the map was drawn last.
    area: Rc<Cell<Bounds<Pixels>>>,
    view: View,
    /// Somebody chose what the map shows; until then it is the whole level.
    chosen: bool,
    /// The level it was chosen in: another one is shown whole.
    level: Option<std::path::PathBuf>,
    drag: Option<Drag>,
    pointer: Option<Point<Pixels>>,
    menu: Option<ContextMenu>,
}

struct Drag {
    from: Point<Pixels>,
    center: [f32; 2],
    moved: bool,
}

/// What of the world the map shows. X, forward, goes up; Y goes to the right.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    /// The point of the world in the middle of the map, in metres.
    center: [f32; 2],
    /// Metres in a pixel.
    scale: f32,
}

impl Default for View {
    fn default() -> Self {
        Self { center: [0.0; 2], scale: 4.0 }
    }
}

impl View {
    const CLOSEST: f32 = 0.1;
    const FARTHEST: f32 = 200.0;

    /// Shows the whole of `state` in an area of `width` × `height` pixels.
    fn whole(state: &WorldState, width: f32, height: f32) -> Self {
        let mut low = [f32::MAX; 2];
        let mut high = [f32::MIN; 2];
        let corners = state.map.iter().flat_map(|cell| [cell.at, cell.at.map(|at| at + cell.side)]).chain(state.ground.iter().flatten().copied());
        for corner in corners {
            for axis in 0..2 {
                low[axis] = low[axis].min(corner[axis]);
                high[axis] = high[axis].max(corner[axis]);
            }
        }
        if low[0] > high[0] {
            return Self::default();
        }
        let scale = ((high[1] - low[1]) / width.max(1.0)).max((high[0] - low[0]) / height.max(1.0)) * 1.08;
        Self { center: [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0], scale: scale.clamp(Self::CLOSEST, Self::FARTHEST) }
    }

    fn to_map(self, at: [f32; 2], area: Bounds<Pixels>) -> Point<Pixels> {
        let middle = area.center();
        point(middle.x + px((at[1] - self.center[1]) / self.scale), middle.y - px((at[0] - self.center[0]) / self.scale))
    }

    fn to_world(self, at: Point<Pixels>, area: Bounds<Pixels>) -> [f32; 2] {
        let from_middle = at - area.center();
        [self.center[0] - f32::from(from_middle.y) * self.scale, self.center[1] + f32::from(from_middle.x) * self.scale]
    }

    /// Zooms by `factor`, keeping the point of the world under `at` where it is.
    fn zoomed(self, factor: f32, at: Point<Pixels>, area: Bounds<Pixels>) -> Self {
        let held = self.to_world(at, area);
        let zoomed = Self { scale: (self.scale * factor).clamp(Self::CLOSEST, Self::FARTHEST), ..self };
        let now = zoomed.to_world(at, area);
        Self { center: [zoomed.center[0] + held[0] - now[0], zoomed.center[1] + held[1] - now[1]], ..zoomed }
    }
}

/// Shows the panel (Window › Large World, Level Settings).
pub fn show(cx: &mut App) {
    if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
        workspace.update(cx, |workspace, cx| workspace.show_panel(PanelKind::LargeWorld, cx));
    }
}

/// The entity with the settings of the large world, if the open level is one.
pub fn settings_entity(cx: &App) -> Option<u64> {
    Session::global(cx).read(cx).large_world?.settings
}

/// Makes the open level a large world, with undo.
pub fn turn_on(cx: &mut App) {
    if settings_entity(cx).is_some() {
        return;
    }
    let settings = super::level_settings::settings_entity(cx);
    Session::global(cx).update(cx, |session, cx| match settings {
        Some(entity) => session.add_component(entity, COMPONENT.to_owned(), cx),
        None => session.create_entity(oxide_protocol::editing::EntityKind::LargeWorld, None, None, cx),
    });
}

/// The open level goes back to be a single file, always loaded whole, with undo.
pub fn turn_off(cx: &mut App) {
    let Some(entity) = settings_entity(cx) else { return };
    Session::global(cx).update(cx, |session, cx| {
        session.run_brp(
            "Load This Level Whole",
            cx,
            move |client| Ok(only_large_world(&client.component_names(entity)?)),
            move |session, only, cx| {
                if only {
                    session.delete(vec![entity], cx);
                } else {
                    session.remove_component(entity, COMPONENT.to_owned(), cx);
                }
            },
        );
    });
}

/// An object with these `components` is there only to say that the level is a large world, and
/// goes away with that. The one with the music of the level stays.
fn only_large_world(components: &[String]) -> bool {
    /// What an object has that is nothing in particular.
    const ANY_OBJECT: &[&str] = &[
        "Name",
        "Transform",
        "GlobalTransform",
        "TransformTreeChanged",
        "Visibility",
        "InheritedVisibility",
        "ViewVisibility",
        "EditorFolder",
        "AlwaysLoaded",
        "LevelObject",
        "ObjectId",
        "Signature",
    ];
    components.iter().all(|name| name == COMPONENT || ANY_OBJECT.contains(&name.rsplit("::").next().unwrap_or(name)))
}

/// `5,012 of 100,007 objects loaded`, for the open level.
pub fn loaded_text(cx: &App) -> Option<SharedString> {
    let world = Session::global(cx).read(cx).large_world?;
    let mut text = trf("{loaded} of {count} objects loaded", &[("loaded", &grouped(world.loaded)), ("count", &grouped(world.objects))]).to_string();
    if world.arriving > 0 {
        text.push_str(&format!(" · {}", trf("{count} cells arriving", &[("count", &world.arriving)])));
    }
    Some(text.into())
}

/// `100,007`.
pub fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// Asks the game why an object is loaded or is not, and says it in a notice.
pub fn explain(entity: u64, name: String, cx: &mut App) {
    let Some(client) = Session::global(cx).read(cx).client() else { return };
    let answer = cx.background_executor().spawn(async move {
        let value = client.call(methods::WHY, Some(serde_json::json!({ "entity": entity })))?;
        anyhow::Ok(serde_json::from_value::<oxide_protocol::mosaic::WhyLoaded>(value)?)
    });
    cx.spawn(async move |cx| {
        let answer = answer.await;
        cx.update(|cx| match answer {
            Ok(why) => {
                let title = if why.loaded { trf("{name} is loaded", &[("name", &name)]) } else { trf("{name} is not loaded", &[("name", &name)]) };
                crate::toasts::Toast::info(title).text(reasons(&why).join("\n")).show(cx)
            }
            Err(err) => crate::toasts::Toast::error(tr("Cannot tell why it is loaded")).text(format!("{err:#}")).show(cx),
        });
    })
    .detach();
}

/// Why an object is loaded, one reason in each line.
pub fn reasons(why: &oxide_protocol::mosaic::WhyLoaded) -> Vec<String> {
    use oxide_protocol::mosaic::LoadedBecause::*;
    let metres = |value: f32| format!("{value:.0} m");
    why.reasons
        .iter()
        .map(|reason| match reason {
            NotLargeWorld => tr("This level is always loaded whole.").to_string(),
            OfTheLevel { object, component } => {
                let short = component.rsplit("::").next().unwrap_or(component);
                trf("It belongs to the whole level, and is always loaded: {object} has {component}.", &[("object", object), ("component", &short)]).to_string()
            }
            Near { who, distance, range } => trf(
                "It is {distance} from {who}, around which {range} are loaded.",
                &[("distance", &metres(*distance)), ("who", who), ("range", &metres(*range))],
            )
            .to_string(),
            Far { who, distance, range } => trf(
                "The nearest is {who}, {distance} away: {range} are loaded around it.",
                &[("distance", &metres(*distance)), ("who", who), ("range", &metres(*range))],
            )
            .to_string(),
            Selected => tr("It is near something that is selected.").to_string(),
            Asked => tr("Something used it a moment ago.").to_string(),
            NotSaved => tr("The level has not been saved since it was made.").to_string(),
        })
        .collect()
}

/// Calls the game, and does something with the answer or says what went wrong.
fn ask<T: serde::de::DeserializeOwned + Send + 'static>(method: &'static str, params: impl serde::Serialize, failed: &'static str, cx: &mut App, then: impl FnOnce(T, &mut App) + 'static) {
    let (Some(client), Ok(params)) = (Session::global(cx).read(cx).client(), serde_json::to_value(params)) else { return };
    let answer = cx.background_executor().spawn(async move { anyhow::Ok(serde_json::from_value::<T>(client.call(method, Some(params))?)?) });
    cx.spawn(async move |cx| {
        let answer = answer.await;
        cx.update(|cx| match answer {
            Ok(answer) => then(answer, cx),
            Err(err) => drop(crate::toasts::Toast::error(tr(failed)).text(format!("{err:#}")).show(cx)),
        });
    })
    .detach();
}

/// Selects what stands in the square of the map that a point is in, loaded or not.
pub fn select_inside(at: [f32; 2], cx: &mut App) {
    ask::<oxide_protocol::editing::EntityList>(methods::INSIDE, GoTo { at }, "Cannot select what is there", cx, |here, cx| {
        if !here.entities.is_empty() {
            Session::global(cx).update(cx, |session, cx| session.set_selection(here.entities, cx));
        }
    });
}

/// Puts `x, y, z` of the ground there in the clipboard.
fn copy_place(at: [f32; 2], cx: &mut App) {
    ask::<[f32; 3]>(methods::GROUND, GoTo { at }, "Cannot read the height of the ground", cx, |[x, y, z], cx| {
        let text = format!("{x:.2}, {y:.2}, {z:.2}");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
        crate::toasts::Toast::success(tr("Coordinates Copied")).text(text).show(cx);
    });
}

fn keep_loaded(at: [f32; 2], keep: bool, cx: &mut App) {
    ask::<serde_json::Value>(methods::KEEP, KeepLoaded { at, keep }, "Cannot keep it loaded", cx, |_, _| {});
}

/// The smallest square with something in it that a point is in.
fn square_at(state: &WorldState, at: [f32; 2]) -> Option<&CellState> {
    let is_in = |cell: &&CellState| cell.objects > 0 && (0..2).all(|axis| (cell.at[axis]..cell.at[axis] + cell.side).contains(&at[axis]));
    state.map.iter().filter(is_in).min_by(|a, b| a.side.total_cmp(&b.side))
}

/// A point is in one of the places that are kept loaded.
fn is_kept(state: &WorldState, at: [f32; 2]) -> bool {
    state.around.iter().any(|around| around.kept && (around.at[0] - at[0]).hypot(around.at[1] - at[1]) <= state.loading_range)
}

impl LargeWorldPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let settings = cx.new(|cx| DetailsPanel::pinned(&[COMPONENT], tr("This level is always loaded whole."), cx));
        Self {
            focus: cx.focus_handle(),
            settings,
            state: None,
            in_flight: false,
            last: None,
            last_map: None,
            area: Rc::default(),
            view: View::default(),
            chosen: false,
            level: None,
            drag: None,
            pointer: None,
            menu: None,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < FOLLOW) {
            return;
        }
        let level = Session::global(cx).read(cx).scene_path.clone();
        let other = self.level != level;
        let cells = other || self.state.is_none() || self.last_map.is_none_or(|t| t.elapsed() >= REFRESH);
        let Some(client) = Session::global(cx).read(cx).client() else {
            self.state = None;
            return;
        };
        self.in_flight = true;
        self.last = Some(Instant::now());
        if cells {
            self.last_map = self.last;
        }
        cx.spawn(async move |this, cx| {
            let params = serde_json::to_value(WorldStateParams { cells }).ok();
            let state = cx.background_executor().spawn(async move { anyhow::Ok(serde_json::from_value::<WorldState>(client.call(methods::STATE, params)?)?) }).await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                let map = this.state.take();
                this.state = state.ok().filter(|state| state.large_world).map(|mut state| {
                    if !cells && let Some(before) = map {
                        // The cells are those of a moment ago.
                        let before = Rc::try_unwrap(before).unwrap_or_else(|before| (*before).clone());
                        (state.map, state.player_starts) = (before.map, before.player_starts);
                    }
                    Rc::new(state)
                });
                if other {
                    this.chosen = false;
                    this.level = level;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FOLLOW).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// The camera of the editor goes above a point of the map, if one looks through it.
    fn go(&self, at: [f32; 2], cx: &mut App) {
        let session = Session::global(cx).read(cx);
        if session.playing && !session.ejected {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.background_executor()
            .spawn(async move {
                if let Ok(params) = serde_json::to_value(GoTo { at }) {
                    let _ = client.call(methods::GO, Some(params));
                }
            })
            .detach();
    }

    /// Shows the whole level, and goes on doing it.
    pub fn show_whole(&mut self, cx: &mut Context<Self>) {
        self.chosen = false;
        self.follow_whole();
        cx.notify();
    }

    fn follow_whole(&mut self) {
        let area = self.area.get();
        if let Some(state) = &self.state
            && !self.chosen
            && area.size.width > px(1.)
        {
            self.view = View::whole(state, area.size.width.into(), area.size.height.into());
        }
    }

    /// Brings the camera to the middle of the map, as large as things are now.
    pub fn show_camera(&mut self, cx: &mut Context<Self>) {
        if let Some(camera) = self.state.as_ref().and_then(|state| state.around.first()) {
            (self.view.center, self.chosen) = (camera.at, true);
            cx.notify();
        }
    }

    /// Makes things `factor` times as large around `at`, or around the middle of the map.
    pub fn zoom(&mut self, factor: f32, at: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let area = self.area.get();
        (self.view, self.chosen) = (self.view.zoomed(1.0 / factor.max(1e-3), at.unwrap_or(area.center()), area), true);
        cx.notify();
    }

    /// What the map shows, for the control API.
    pub fn shown(&self, cx: &App) -> serde_json::Value {
        let starts = Settings::global(cx).map_player_starts;
        serde_json::json!({ "center": self.view.center, "metres_per_pixel": self.view.scale, "whole": !self.chosen, "camera_in_view": !self.camera_is_out(), "player_starts": starts })
    }

    /// The camera is beyond the edges of the map.
    fn camera_is_out(&self) -> bool {
        let area = self.area.get();
        self.state.as_ref().and_then(|state| state.around.first()).is_some_and(|camera| !area.contains(&self.view.to_map(camera.at, area)))
    }

    fn open_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.view.to_world(position, self.area.get());
        let session = Session::global(cx).read(cx);
        // The game looks through its own camera, and this moves the one of the editor.
        let is_seen = !session.playing || session.ejected;
        let is_edited = !session.playing;
        let (objects, kept) = self.state.as_ref().map_or((0, false), |state| (square_at(state, at).map_or(0, |cell| cell.objects), is_kept(state, at)));
        let panel = cx.weak_entity();
        let (chosen, me) = (self.chosen, panel.clone());
        self.drag = None;
        // What is dragged out of the menu goes on without it.
        let close: crate::add_menu::Close = Rc::new({
            let me = me.clone();
            move |_, cx| {
                let _ = me.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify();
                });
            }
        });
        self.menu = Some(ContextMenu::open(position, |this: &mut Self| &mut this.menu, window, cx, move |menu, window, cx| {
            let why = (!is_seen).then(|| tr("While the game runs it has its own camera: Eject first"));
            let place = SharedString::from(format!("X {:.0}  Y {:.0}", at[0], at[1]));
            let go = context_menu::item("camera", tr("Teleport Here"), why).disabled(!is_seen);
            let playing = || (!is_edited).then(|| tr("Stop the game first"));
            let play = context_menu::item("play", tr("Play From Here"), playing().or_else(|| Some(tr("The player starts here, on the ground, and not at the Player Start"))));
            let select = match objects {
                0 => context_menu::item("select-all", tr("Select Objects Here"), Some(tr("There is nothing in this square"))),
                1 => context_menu::item("select-all", tr("Select the Object Here"), None),
                count => context_menu::item("select-all", trf("Select {count} Objects Here", &[("count", &grouped(count))]), Some(tr("What stands in the square under the pointer, also when it is not loaded"))),
            };
            let keep = if kept {
                context_menu::item("large-world", tr("Stop Keeping This Loaded"), None)
            } else {
                context_menu::item("large-world", tr("Keep Loaded"), Some(tr("What is around here stays loaded wherever the camera goes, until the level is closed")))
            };
            let menu = menu
                .label(place)
                .item(go.on_click(move |_, _, cx| drop(panel.update(cx, |this, cx| this.go(at, cx)))))
                .item(play.disabled(!is_edited).on_click(move |_, _, cx| Session::global(cx).update(cx, |session, cx| session.play_from(at, cx))))
                .separator();
            let menu = if is_edited {
                menu.submenu_with_icon(Some(crate::icons::component("create")), tr("Add Here"), window, cx, move |menu, window, cx| crate::add_menu::entries(menu, Spot::Ground(at), close.clone(), window, cx))
            } else {
                menu
            };
            menu.item(select.disabled(!is_edited || objects == 0).on_click(move |_, _, cx| select_inside(at, cx)))
                .item(keep.disabled(!is_edited).on_click(move |_, _, cx| keep_loaded(at, !kept, cx)))
                .item(context_menu::item("copy", tr("Copy Coordinates"), Some(tr("X, Y and the height of the ground"))).on_click(move |_, _, cx| copy_place(at, cx)))
                .separator()
                .item(context_menu::item("look-through", tr("Center on the Camera"), None).on_click({
                    let me = me.clone();
                    move |_, _, cx| drop(me.update(cx, |this, cx| this.show_camera(cx)))
                }))
                .item(context_menu::item("frame", tr("Show the Whole Level"), None).disabled(!chosen).on_click(move |_, _, cx| drop(me.update(cx, |this, cx| this.show_whole(cx)))))
        }));
        cx.notify();
    }

    /// The zoom, and the way back to the camera when it is out of the map.
    fn buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let sign = |id: &'static str, sign: &'static str, tip: SharedString| {
            div()
                .id(id)
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(rgba(0x2b2f36e0))
                .cursor_pointer()
                .hover(|style| style.bg(rgb(0x3d434d)))
                .text_sm()
                .font_weight(gpui::FontWeight::BOLD)
                .child(sign)
                .tooltip(ui::tooltip(tip))
        };
        let picture = |id: &'static str, icon: &str, tip: SharedString| sign(id, "", tip).child(crate::icons::icon(icon, 0xffffff, 14.));
        let starts = Settings::global(cx).map_player_starts;
        let starts_tip = if starts { tr("Hide the Player Starts") } else { tr("Show the Player Starts") };
        div()
            .absolute()
            .top_2()
            .right_2()
            .flex()
            .flex_col()
            .gap_1()
            // A press here is not one on the map.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(sign("large-world-closer", "+", tr("Zoom In (mouse wheel)")).on_click(cx.listener(|this, _, _, cx| this.zoom(1.0 / ZOOM_STEP, None, cx))))
            .child(sign("large-world-farther", "−", tr("Zoom Out (mouse wheel)")).on_click(cx.listener(|this, _, _, cx| this.zoom(ZOOM_STEP, None, cx))))
            .child(
                sign("large-world-starts", "", starts_tip)
                    .when(starts, |this| this.bg(rgb(ui::ACCENT)).hover(|style| style.bg(rgb(ui::ACCENT))))
                    .child(crate::icons::icon("player-start", if starts { 0xffffff } else { 0x9aa3ad }, 14.))
                    .on_click(cx.listener(|_, _, _, cx| {
                        crate::settings::update(cx, |settings| settings.map_player_starts ^= true);
                        cx.notify();
                    })),
            )
            .when(self.chosen, |this| {
                this.child(picture("large-world-whole", "frame", tr("Show the Whole Level: resets the zoom")).on_click(cx.listener(|this, _, _, cx| this.show_whole(cx))))
            })
            .when(self.camera_is_out(), |this| {
                this.child(picture("large-world-camera", "look-through", tr("Center on the Camera, with the same zoom")).on_click(cx.listener(|this, _, _, cx| this.show_camera(cx))))
            })
    }

    /// The names of who is under the pointer, beside it.
    fn name_tag(&self, state: &WorldState, starts: bool) -> Option<gpui::AnyElement> {
        let here = under(state, starts, self.view, self.area.get(), self.pointer?);
        let (_, first) = *here.first()?;
        let names: Vec<SharedString> = here.iter().map(|(name, _)| tr_dyn(name)).collect();
        let area = self.area.get();
        let at = self.view.to_map(first, area) - area.origin;
        let tag = div().absolute().px_2().py(px(2.)).rounded(px(4.)).bg(rgba(0x000000c8)).text_xs().whitespace_nowrap().child(names.join(" · "));
        // On the side where there is room.
        let tag = if at.x > area.size.width / 2. { tag.right(area.size.width - at.x + px(12.)) } else { tag.left(at.x + px(12.)) };
        Some(tag.top((at.y - px(10.)).max(px(2.))).into_any_element())
    }

    fn map(&mut self, state: Rc<WorldState>, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow_whole();
        let (area, view) = (self.area.clone(), self.view);
        let dragged = self.drag.as_ref().is_some_and(|drag| drag.moved);
        let starts = Settings::global(cx).map_player_starts;
        let tag = (!dragged).then(|| self.name_tag(&state, starts)).flatten();
        let marks = if starts { self.start_marks(&state) } else { Vec::new() };
        // What "here" is, in the menu.
        let square = self.pointer.filter(|_| !dragged).and_then(|at| square_at(&state, view.to_world(at, self.area.get())).copied());
        let picture = canvas(move |bounds, _, _| area.set(bounds), move |bounds, _, window, _| paint(&state, view, square, bounds, window)).absolute().inset_0();
        div()
            .id("large-world-map")
            .relative()
            .w_full()
            .h(px(320.))
            .flex_none()
            .overflow_hidden()
            .bg(rgb(0x14171c))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .cursor(if dragged { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
            .child(picture)
            .child(self.readout())
            .children(marks)
            .children(tag)
            .child(self.buttons(cx))
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !inside {
                    this.pointer = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, event: &MouseDownEvent, window, cx| this.open_menu(event.position, window, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _| this.drag = Some(Drag { from: event.position, center: this.view.center, moved: false })),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.pointer = Some(event.position);
                if let Some(drag) = &mut this.drag {
                    let by = event.position - drag.from;
                    drag.moved |= f32::from(by.x).hypot(f32::from(by.y)) > 3.0;
                    if drag.moved {
                        this.chosen = true;
                        this.view.center = [drag.center[0] + f32::from(by.y) * this.view.scale, drag.center[1] - f32::from(by.x) * this.view.scale];
                    }
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    if this.drag.take().is_some_and(|drag| !drag.moved) {
                        this.go(this.view.to_world(event.position, this.area.get()), cx);
                    }
                }),
            )
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.drag = None))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let steps = f32::from(event.delta.pixel_delta(px(40.)).y) / 40.0;
                this.zoom(0.85f32.powf(-steps), Some(event.position), cx);
            }))
    }

    /// The Player Starts, over the squares and the circles.
    fn start_marks(&self, state: &WorldState) -> Vec<gpui::AnyElement> {
        const SIDE: f32 = 16.0;
        let area = self.area.get();
        let color = crate::icons::EntityIcon::PlayerStart.color();
        let places = state.player_starts.iter().map(|start| self.view.to_map(start.at, area)).filter(|at| area.contains(at));
        places
            .map(|at| {
                let at = at - area.origin;
                div().absolute().left(at.x - px(SIDE / 2.)).top(at.y - px(SIDE / 2.)).size(px(SIDE)).child(crate::icons::icon("player-start", color, SIDE)).into_any_element()
            })
            .collect()
    }

    /// What is under the pointer and what can be done, at the bottom of the map.
    fn readout(&self) -> impl IntoElement {
        let place = self.pointer.map(|at| self.view.to_world(at, self.area.get())).map(|[x, y]| SharedString::from(format!("X {x:.0}  Y {y:.0}")));
        div()
            .absolute()
            .left_2()
            .right_2()
            .bottom_1()
            .flex()
            .gap_3()
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .whitespace_nowrap()
            .overflow_hidden()
            .children(place)
            .child(div().min_w(px(0.)).text_ellipsis().overflow_hidden().child(tr("Click to go there. Drag to move, wheel to zoom.")))
    }
}

/// Who is at `pointer` or right beside it, the nearest first, and where: a player and its camera
/// are often in the same place. With the Player Starts, if they are shown.
fn under(state: &WorldState, starts: bool, view: View, area: Bounds<Pixels>, pointer: Point<Pixels>) -> Vec<(&str, [f32; 2])> {
    let away = |at: [f32; 2]| {
        let by = view.to_map(at, area) - pointer;
        f32::from(by.x).hypot(f32::from(by.y))
    };
    let everybody = state.around.iter().map(|LoadedAround { name, at, .. }| (name.as_str(), *at));
    let starts = state.player_starts.iter().filter(|_| starts).map(|start| (start.name.as_str(), start.at));
    let mut here: Vec<_> = everybody.chain(starts).filter(|(_, at)| away(*at) <= ON_IT).collect();
    here.sort_by(|a, b| away(a.1).total_cmp(&away(b.1)));
    here
}

/// How bright a cell is, from how many objects it holds.
fn strength(objects: usize) -> f32 {
    (0.25 + (objects as f32).ln_1p() / 8.0).min(0.9)
}

/// `square`: the one under the pointer.
fn paint(state: &WorldState, view: View, square: Option<CellState>, area: Bounds<Pixels>, window: &mut Window) {
    window.with_content_mask(Some(gpui::ContentMask { bounds: area }), |window| {
        // What is wide first: the small cells stand on it.
        let mut cells: Vec<_> = state.map.iter().collect();
        cells.sort_by(|a, b| b.side.total_cmp(&a.side));
        for cell in cells {
            let corner = view.to_map([cell.at[0] + cell.side, cell.at[1]], area);
            let side = px((cell.side / view.scale).max(1.0));
            let square = Bounds::new(corner, size(side, side));
            if !square.intersects(&area) {
                continue;
            }
            let color = match cell.phase {
                CellPhase::Loaded => LOADED,
                CellPhase::Arriving | CellPhase::Leaving => ARRIVING,
                CellPhase::Away => AWAY,
            };
            let mut color: Hsla = rgb(color).into();
            color.a = strength(cell.objects);
            window.paint_quad(fill(square, color));
            if side > px(6.) {
                window.paint_quad(gpui::outline(square, rgba(0x00000040), gpui::BorderStyle::Solid));
            }
        }
        if let Some(cell) = square {
            let corner = view.to_map([cell.at[0] + cell.side, cell.at[1]], area);
            let side = px((cell.side / view.scale).max(4.0));
            window.paint_quad(gpui::outline(Bounds::new(corner, size(side, side)), rgba(0xffffffc0), gpui::BorderStyle::Solid));
        }
        for ground in &state.ground {
            let corners = ground.map(|corner| view.to_map(corner, area));
            figure(PathBuilder::stroke(px(1.)), &corners, rgba(0xc9b27a90).into(), window);
        }
        for around in &state.around {
            let at = view.to_map(around.at, area);
            let range = around.range * state.range_scale;
            let sight: Vec<_> = around.sight.iter().map(|way| view.to_map([around.at[0] + way[0] * range, around.at[1] + way[1] * range], area)).collect();
            figure(PathBuilder::fill(), &sight, rgba(0xffffff48).into(), window);
            let (line, dot) = if around.kept { (rgba((KEPT << 8) | 0xb0), rgb(KEPT)) } else { (rgba(0xffffff70), rgb(0xffffff)) };
            circle(at, range / view.scale, line.into(), window);
            window.paint_quad(fill(Bounds::centered_at(at, size(px(7.), px(7.))), dot).corner_radii(px(3.5)));
        }
    });
}

fn circle(center: Point<Pixels>, radius: f32, color: Hsla, window: &mut Window) {
    const SIDES: usize = 64;
    let around = std::array::from_fn::<_, SIDES, _>(|step| {
        let (sin, cos) = (step as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
        point(center.x + px(cos * radius), center.y + px(sin * radius))
    });
    figure(PathBuilder::stroke(px(1.5)), &around, color, window);
}

/// A closed line through some points, or what is in it.
fn figure(mut path: PathBuilder, corners: &[Point<Pixels>], color: Hsla, window: &mut Window) {
    let [first, others @ ..] = corners else { return };
    if others.len() < 2 {
        return;
    }
    path.move_to(*first);
    others.iter().for_each(|corner| path.line_to(*corner));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

panel_presentation!(LargeWorldPanel, PanelKind::LargeWorld);

impl BasePanel for LargeWorldPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::LargeWorld.name()
    }
}

impl Render for LargeWorldPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let connected = Session::global(cx).read(cx).client().is_some();
        let entity = settings_entity(cx);
        self.settings.update(cx, |settings, cx| settings.set_pinned_entity(entity, cx));
        if entity.is_some() {
            self.refresh(cx);
        } else {
            self.state = None;
        }
        let level = super::level_settings::level_name(cx).unwrap_or_else(|| tr("Untitled level").to_string());
        let from_afar = self.state.as_ref().map(|state| state.seen_from_afar).filter(|count| *count > 0);
        let from_afar = from_afar.map(|count| trf("{count} in view from afar", &[("count", &grouped(count))]).into());
        let counts = loaded_text(cx).into_iter().chain(from_afar);
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_2()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(crate::icons::icon("large-world", crate::icons::SCENE_COLOR, 16.))
            // Beside the name what fits, the rest under it.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .child(
                        div()
                            .max_w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_sm()
                            .font_weight(gpui::FontWeight::BOLD)
                            .text_color(rgb(crate::icons::SCENE_COLOR))
                            .child(level),
                    )
                    .children(counts.map(|text| div().whitespace_nowrap().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text))),
            );
        let panel = div().track_focus(&self.focus).size_full().flex().flex_col().bg(rgb(ui::PANEL_BG)).text_color(rgb(ui::TEXT)).child(bounds_tracker(PanelKind::LargeWorld)).child(header);
        if !connected {
            return panel.child(div().p_3().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Loading level…")));
        }
        if entity.is_none() {
            return panel.child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(tr("This level is loaded whole when it opens."))
                    .child(div().text_color(rgb(ui::TEXT_DIM)).child(tr("As a Large World, only what is around the player and around the camera is loaded: a level of kilometres, with hundreds of thousands of objects, opens in a moment. On disk it becomes many small files, so two people can edit it at the same time.")))
                    .child(div().flex().child(
                        ui::icon_button("large-world-on", "large-world", Some(tr("Make This Level a Large World")), false, |_, _, cx| turn_on(cx))
                            .tooltip(ui::tooltip(tr("The files change at the next save. It can be undone"))),
                    )),
            );
        }
        let map = self.state.clone().map(|state| self.map(state, cx).into_any_element());
        let squeezed = Session::global(cx).read(cx).large_world.is_some_and(|world| world.squeezed);
        let body = div()
            .id("large-world-body")
            .size_full()
            .flex()
            .flex_col()
            .pb_3()
            .children(squeezed.then(|| {
                div().px_2().py_1().text_xs().text_color(rgb(0xffc460)).child(tr("There are too many objects around the camera: less is loaded, so as not to run out of memory."))
            }))
            .child(div().px_1().child(self.settings.clone()))
            .child(div().px_2().pt_2().flex().child(
                ui::icon_button("large-world-off", "level-settings", Some(tr("Load This Level Whole")), false, |_, _, cx| turn_off(cx))
                    .tooltip(ui::tooltip(tr("It goes back to be a single file at the next save. It can be undone"))),
            ));
        panel.children(map).children(self.menu.as_ref().map(ContextMenu::render)).child(div().flex().flex_1().min_h(px(0.)).child(body.pr(px(14.)).overflow_y_scrollbar()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::mosaic::{CellState, LoadedBecause, WhyLoaded};

    fn area() -> Bounds<Pixels> {
        Bounds::new(point(px(10.), px(20.)), size(px(400.), px(200.)))
    }

    #[test]
    fn a_point_of_the_map_is_a_point_of_the_world() {
        let view = View { center: [100.0, -50.0], scale: 2.0 };
        // Forward is up, right is right.
        assert_eq!(view.to_map([100.0, -50.0], area()), point(px(210.), px(120.)));
        assert_eq!(view.to_map([120.0, -30.0], area()), point(px(220.), px(110.)));
        let back = view.to_world(point(px(220.), px(110.)), area());
        assert_eq!(back, [120.0, -30.0]);
        // Zooming keeps what is under the pointer where it is.
        let at = point(px(300.), px(40.));
        let zoomed = view.zoomed(0.5, at, area());
        assert_eq!(zoomed.scale, 1.0);
        assert_eq!(zoomed.to_world(at, area()), view.to_world(at, area()));
    }

    #[test]
    fn what_is_more_than_a_large_world_stays_when_it_is_no_more_one() {
        let has = |more: &[&str]| {
            let mut names = vec!["bevy_ecs::name::Name", "bevy_transform::components::transform::Transform", "oxide_net::id::ObjectId", COMPONENT];
            names.extend(more);
            only_large_world(&names.into_iter().map(str::to_owned).collect::<Vec<_>>())
        };
        assert!(has(&[]) && has(&["oxide_runtime::folders::EditorFolder"]));
        assert!(!has(&["oxide_audio::music::LevelMusic"]) && !has(&["bevy_ecs::hierarchy::Children"]));
    }

    #[test]
    fn the_whole_level_fits_in_the_map() {
        let cell = |x: f32, y: f32| CellState { at: [x, y], side: 64.0, phase: CellPhase::Away, objects: 1 };
        let state = WorldState { map: vec![cell(-1024.0, 0.0), cell(960.0, 512.0)], ..Default::default() };
        let view = View::whole(&state, 400.0, 200.0);
        assert_eq!(view.center, [0.0, 288.0]);
        let (low, high) = (view.to_map([1024.0, 0.0], area()), view.to_map([-1024.0, 576.0], area()));
        assert!(low.y >= area().origin.y && high.y <= area().bottom_right().y, "{low:?} {high:?}");
        assert_eq!(View::whole(&WorldState::default(), 400.0, 200.0), View::default());
        // With all of its landscape, also where there is nothing.
        let state = WorldState { ground: vec![[[-2048.0, -2048.0], [2048.0, -2048.0], [2048.0, 2048.0], [-2048.0, 2048.0]]], ..state };
        assert_eq!(View::whole(&state, 400.0, 200.0).center, [0.0, 0.0]);
    }

    #[test]
    fn the_name_is_of_who_is_under_the_pointer() {
        let who = |name: &str, x: f32| LoadedAround { name: name.into(), at: [x, 0.0], ..Default::default() };
        let start = oxide_protocol::mosaic::PlayerStartAt { entity: 1, name: "Start".into(), at: [80.0, 0.0] };
        let state = WorldState { around: vec![who("Camera", 0.0), who("Player", 16.0)], player_starts: vec![start], ..Default::default() };
        let view = View { center: [0.0; 2], scale: 2.0 };
        let names = |up: f32, starts: bool| {
            let middle = area().center();
            under(&state, starts, view, area(), point(middle.x, middle.y - px(up))).iter().map(|(name, _)| *name).collect::<Vec<_>>().join(" ")
        };
        assert_eq!([0.0, 7.0, 19.0, 30.0].map(|up| names(up, false)), ["Camera Player", "Player Camera", "Player", ""]);
        // The Player Starts only when they are shown.
        assert_eq!([names(40.0, false), names(40.0, true)], ["", "Start"]);
    }

    #[test]
    fn here_is_the_smallest_square_with_something() {
        let cell = |x: f32, side: f32, objects: usize| CellState { at: [x, 0.0], side, phase: CellPhase::Away, objects };
        let around = LoadedAround { at: [1000.0, 0.0], kept: true, ..Default::default() };
        let state = WorldState { map: vec![cell(0.0, 256.0, 2), cell(64.0, 64.0, 5), cell(128.0, 64.0, 0)], around: vec![around], loading_range: 256.0, ..Default::default() };
        let objects = |x: f32| square_at(&state, [x, 10.0]).map(|cell| cell.objects);
        assert_eq!([70.0, 130.0, 300.0].map(objects), [Some(5), Some(2), None]);
        assert!(is_kept(&state, [1200.0, 0.0]) && !is_kept(&state, [1300.0, 0.0]) && !is_kept(&state, [0.0, 0.0]));
    }

    #[test]
    fn large_numbers_can_be_read() {
        assert_eq!([0, 999, 1000, 100_007].map(grouped), ["0", "999", "1,000", "100,007"]);
    }

    #[test]
    fn every_reason_has_its_words() {
        let why = WhyLoaded {
            loaded: true,
            reasons: vec![
                LoadedBecause::OfTheLevel { object: "Sky".into(), component: "oxide_runtime::sky::Sky".into() },
                LoadedBecause::Near { who: "Camera".into(), distance: 12.4, range: 256.0 },
            ],
        };
        assert_eq!(reasons(&why), ["It belongs to the whole level, and is always loaded: Sky has Sky.", "It is 12 m from Camera, around which 256 m are loaded."]);
    }
}
