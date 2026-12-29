//! Large World: the level seen from above, with what of it is loaded
//! (`docs/large-worlds.md`).
//!
//! - The map: every cell of the level, brighter where there are more objects; the ones that are
//!   loaded in blue, the ones on their way in orange. The circles are what the level is loaded
//!   around. Drag to move, wheel to zoom, a click takes the camera there.
//! - Below it, the settings of the level (`LargeWorld`), as in Details.
//!
//! The map comes from the game (`oxide.mosaic.state`), twice a second while the panel is drawn.

use super::{DetailsPanel, PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{App, Bounds, Context, Entity, FocusHandle, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, Render, ScrollEvent, SharedString, Window, canvas, div, fill, point, prelude::*, px, rgb, rgba, size};
use gpui_component::dock::BasePanel;
use gpui_component::scroll::ScrollableElement as _;
use oxide_protocol::mosaic::{CellPhase, GoTo, WorldState, WorldStateParams, methods};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The component that makes a level a large world.
pub const COMPONENT: &str = "oxide_runtime::mosaic::LargeWorld";

/// How often the map is read from the game.
const REFRESH: Duration = Duration::from_millis(500);

const LOADED: u32 = 0x3d9bff;
const ARRIVING: u32 = 0xffa940;
const AWAY: u32 = 0x5a6472;

pub struct LargeWorldPanel {
    focus: FocusHandle,
    settings: Entity<DetailsPanel>,
    state: Option<Rc<WorldState>>,
    in_flight: bool,
    last: Option<Instant>,
    /// Where the map was drawn last.
    area: Rc<Cell<Bounds<Pixels>>>,
    view: View,
    /// The level the view was fitted to: another one is shown whole.
    fitted: Option<std::path::PathBuf>,
    drag: Option<Drag>,
    pointer: Option<[f32; 2]>,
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
        for cell in &state.map {
            for axis in 0..2 {
                low[axis] = low[axis].min(cell.at[axis]);
                high[axis] = high[axis].max(cell.at[axis] + cell.side);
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
            area: Rc::default(),
            view: View::default(),
            fitted: None,
            drag: None,
            pointer: None,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.in_flight || self.last.is_some_and(|t| t.elapsed() < REFRESH) {
            return;
        }
        let Some(client) = Session::global(cx).read(cx).client() else {
            self.state = None;
            return;
        };
        self.in_flight = true;
        self.last = Some(Instant::now());
        let level = Session::global(cx).read(cx).scene_path.clone();
        cx.spawn(async move |this, cx| {
            let params = serde_json::to_value(WorldStateParams { cells: true }).ok();
            let state = cx.background_executor().spawn(async move { anyhow::Ok(serde_json::from_value::<WorldState>(client.call(methods::STATE, params)?)?) }).await;
            this.update(cx, |this, cx| {
                this.in_flight = false;
                this.state = state.ok().filter(|state| state.large_world).map(Rc::new);
                let area = this.area.get();
                if let Some(state) = &this.state
                    && this.fitted != level
                    && area.size.width > px(1.)
                {
                    this.view = View::whole(state, area.size.width.into(), area.size.height.into());
                    this.fitted = level;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// The camera of the editor goes above a point of the map.
    fn go(&self, at: [f32; 2], cx: &mut App) {
        let Some(client) = Session::global(cx).read(cx).client() else { return };
        cx.background_executor()
            .spawn(async move {
                if let Ok(params) = serde_json::to_value(GoTo { at }) {
                    let _ = client.call(methods::GO, Some(params));
                }
            })
            .detach();
    }

    fn map(&self, state: Rc<WorldState>, cx: &mut Context<Self>) -> impl IntoElement {
        let (area, view) = (self.area.clone(), self.view);
        let picture = canvas(move |bounds, _, _| area.set(bounds), move |bounds, _, window, _| paint(&state, view, bounds, window)).absolute().inset_0();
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
            .cursor_crosshair()
            .child(picture)
            .child(self.readout())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, _| this.drag = Some(Drag { from: event.position, center: this.view.center, moved: false })),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.pointer = Some(this.view.to_world(event.position, this.area.get()));
                if let Some(drag) = &mut this.drag {
                    let by = event.position - drag.from;
                    drag.moved |= f32::from(by.x).hypot(f32::from(by.y)) > 3.0;
                    if drag.moved {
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
                this.view = this.view.zoomed(0.85f32.powf(steps), event.position, this.area.get());
                cx.notify();
            }))
    }

    /// What is under the pointer, in the corner of the map.
    fn readout(&self) -> impl IntoElement {
        let text = self.pointer.map_or_else(|| tr("Click to go there. Drag to move, wheel to zoom."), |[x, y]| SharedString::from(format!("X {x:.0}  Y {y:.0}")));
        div().absolute().left_2().bottom_1().text_xs().text_color(rgb(ui::TEXT_DIM)).child(text)
    }
}

/// How bright a cell is, from how many objects it holds.
fn strength(objects: usize) -> f32 {
    (0.25 + (objects as f32).ln_1p() / 8.0).min(0.9)
}

fn paint(state: &WorldState, view: View, area: Bounds<Pixels>, window: &mut Window) {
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
        for around in &state.around {
            let at = view.to_map(around.at, area);
            circle(at, around.range * state.range_scale / view.scale, rgba(0xffffff70).into(), window);
            window.paint_quad(fill(Bounds::centered_at(at, size(px(7.), px(7.))), rgb(0xffffff)).corner_radii(px(3.5)));
        }
    });
}

fn circle(center: Point<Pixels>, radius: f32, color: Hsla, window: &mut Window) {
    const SIDES: usize = 64;
    let mut line = PathBuilder::stroke(px(1.5));
    for step in 0..=SIDES {
        let (sin, cos) = (step as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
        let at = point(center.x + px(cos * radius), center.y + px(sin * radius));
        if step == 0 { line.move_to(at) } else { line.line_to(at) }
    }
    if let Ok(path) = line.build() {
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
        panel.children(map).child(div().flex().flex_1().min_h(px(0.)).child(body.pr(px(14.)).overflow_y_scrollbar()))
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
