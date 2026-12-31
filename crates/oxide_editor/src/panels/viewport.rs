//! The viewport: the game's native window embedded in the panel, with the
//! bar above it for Play/Pause, gizmo mode and game state.
//!
//! GPUI on Windows draws with DirectX and cannot compose native views:
//! nothing of the editor can appear over the game window. For this reason,
//! during a tab drag or with a menu open, the game window is hidden and a
//! placeholder stays in its place.

use crate::context_menu::{self, ContextMenu};
use crate::i18n::{tr, trf};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::session::{Spot, GameState, Session, SnapKind};
use crate::ui;
use crate::win32;
use crate::workspace::Workspace;
use super::content_browser::{self, DraggedAsset, DraggedObject};
use gpui::{Bounds, Context, Entity, FocusHandle, Pixels, SharedString, Window, canvas, div, prelude::*, px, rgb};
use std::cell::Cell;
use std::rc::Rc;
use gpui_component::dock::{BasePanel, TabGroup};
use oxide_protocol::GizmoMode;
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use oxide_protocol::editing::{CameraSpeed, QualityLevel, Snap, ViewAntiAliasing, ViewMode, ViewQuality};

pub struct ViewportPanel {
    focus: FocusHandle,
    active: bool,
    /// Where the game window is (editor window coordinates):
    /// used to translate the drop point of an asset.
    game_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// How narrow the bar is: recomputed when the width changes.
    density: Rc<Cell<Density>>,
    /// The camera speed slider: on a logarithmic scale, like the wheel.
    speed_slider: Entity<SliderState>,
    speed_open: bool,
    /// Intensity and colour of the selected light, next to it.
    light_controls: super::light_controls::LightControls,
    /// The menu of a right click on an object.
    menu: Option<ContextMenu>,
    /// The window takes a moment to become active after that click.
    menu_opened: std::time::Instant,
    /// The menu was opened by the control API: it stays also without the focus.
    menu_asked: bool,
}

/// How long a menu just opened waits for the window to become active.
const MENU_ACTIVATION: std::time::Duration = std::time::Duration::from_millis(500);

/// The bar always stays on one row: the less room there is, the more it compresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Density {
    /// Icons and labels.
    Full,
    /// Icons only for view modes, menus and Restart.
    Icons,
    /// The statistics and the snap steps go away too.
    Tight,
    /// Snap, view modes and Restart in the "⋯" menu.
    Overflow,
}

impl Density {
    fn for_width(width: f32) -> Self {
        match width {
            w if w >= 1180. => Self::Full,
            w if w >= 860. => Self::Icons,
            w if w >= 600. => Self::Tight,
            _ => Self::Overflow,
        }
    }
}

impl ViewportPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let speed = session.read(cx).camera_speed;
        let speed_slider = cx.new(|_| {
            SliderState::new().min(CameraSpeed::MIN.log2()).max(CameraSpeed::MAX.log2()).step(0.02).default_value(speed.log2())
        });
        cx.subscribe(&speed_slider, |_, _, event: &SliderEvent, cx| {
            let SliderEvent::Change(value) = event else { return };
            let speed = value.start().exp2();
            Session::global(cx).update(cx, |session, cx| session.set_camera_speed(speed, cx));
        })
        .detach();
        Self {
            speed_slider,
            speed_open: false,
            light_controls: Default::default(),
            menu: None,
            menu_opened: std::time::Instant::now(),
            menu_asked: false,
            focus: cx.focus_handle(),
            active: true,
            game_bounds: Rc::new(Cell::new(None)),
            density: Rc::new(Cell::new(Density::Icons)),
        }
    }

    /// The menu of a right click: what can be added there, and with an object under
    /// it (already selected) what can be done to the whole selection.
    fn open_menu(&mut self, click: oxide_protocol::ContextClick, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.game_bounds.get() else { return };
        let position = bounds.origin + gpui::point(px(click.at[0]), px(click.at[1]));
        // The game has the keyboard: a menu needs it, for its arrows and Escape.
        if !self.menu_asked {
            window.activate_window();
        }
        let session = Session::global(cx).read(cx);
        let (paste, playing) = (session.clipboard.is_some(), session.playing);
        let at = [click.at[0] / f32::from(bounds.size.width).max(1.), click.at[1] / f32::from(bounds.size.height).max(1.)].map(|part| part.clamp(0., 1.));
        let panel = cx.weak_entity();
        // The entry being dragged goes on without its menu.
        let close: crate::add_menu::Close = std::rc::Rc::new(move |window, cx| {
            let _ = panel.update(cx, |panel, cx| {
                panel.menu = None;
                panel.focus.focus(window, cx);
                cx.notify();
            });
        });
        self.menu = Some(ContextMenu::open(position, |this: &mut Self| &mut this.menu, window, cx, move |mut menu, window, cx| {
            let Some(entity) = click.entity else {
                if !playing {
                    menu = crate::add_menu::entries(menu.label(tr("Add")), Spot::Viewport(at), close, window, cx).separator();
                }
                return menu
                    .item(context_menu::item("open", tr("Paste"), None).on_click(|_, _, cx| {
                        crate::actions::run("edit.paste", cx);
                    }).disabled(!paste))
                    .item(context_menu::item("select-all", tr("Select All"), None).on_click(|_, _, cx| {
                        crate::actions::run("edit.select_all", cx);
                    }));
            };
            if !playing {
                menu = menu.submenu_with_icon(Some(crate::icons::component("create")), tr("Add Here"), window, cx, move |menu, window, cx| {
                    crate::add_menu::entries(menu, Spot::Viewport(at), close.clone(), window, cx)
                });
            }
            menu = crate::change_mesh::submenu(menu, entity, window, cx);
            if !menu.is_empty() {
                menu = menu.separator();
            }
            let command = |icon: &str, label: &'static str, id: &'static str| {
                context_menu::item(icon, tr(label), None).on_click(move |_, _, cx| {
                    crate::actions::run(id, cx);
                })
            };
            menu.item(command("duplicate", "Duplicate", "edit.duplicate"))
                .item(command("document", "Copy", "edit.copy"))
                .item(command("open", "Paste", "edit.paste").disabled(!paste))
                .separator()
                .item(command("trash", "Delete", "edit.delete").danger())
        }));
        self.menu_opened = std::time::Instant::now();
        cx.notify();
    }

    /// The camera speed: the value in the bar, the slider in the menu. The
    /// wheel during flight moves the same value.
    fn speed_control(&self, density: Density, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_component::Sizable;
        use gpui_component::button::Button;
        use gpui_component::popover::Popover;

        let session = Session::global(cx);
        let speed = session.read(cx).camera_speed;
        let slider = self.speed_slider.clone();
        let panel = cx.weak_entity();
        let popover = Popover::new("view-speed")
            .trigger(
                Button::new("view-speed-button")
                    .icon(crate::icons::component("camera-speed"))
                    .when(density < Density::Overflow, |this| this.label(speed_text(speed)))
                    .with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75))).h(px(BAR_HEIGHT)).text_sm(),
            )
            .open(self.speed_open)
            .on_open_change(move |open, _, cx| {
                let open = *open;
                panel
                    .update(cx, |panel, cx| {
                        panel.speed_open = open;
                        cx.notify();
                    })
                    .ok();
            })
            .content(move |_, _, cx| {
                let speed = session.read(cx).camera_speed;
                div()
                    .w(px(220.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .child(div().flex().justify_between().child(tr("Camera Speed")).child(format!("{} m/s", speed_text(speed))))
                    .child(Slider::new(&slider))
            });
        ui::with_tooltip("view-speed-tip", popover, tr("Camera speed (right mouse button + wheel)"))
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let session = Session::global(cx);
        let density = self.density.get();
        let state = session.read(cx);
        let paused = state.paused;
        let playing = state.playing;
        let ejected = state.ejected;
        let mode = state.gizmo_mode;
        let local = state.gizmo_space == oxide_protocol::GizmoSpace::Local;
        let snap = state.snap;
        let snap_steps = state.snap_steps;
        let view_mode = state.view_mode;
        let game_view = state.shows(crate::session::ShowItem::GameView);
        let (looking, camera_selected) = (state.look_through.is_some(), state.selected_camera().is_some());
        let view_modes = state.view_modes.clone();
        let overview_final = crate::cvars::overview_final(state);

        // Gizmo: only the icon with the coloured axes; name and current shortcut
        // (even if customised) in the tooltip.
        let mode_button = |id: &'static str, icon: &'static str, label: &'static str, command: &'static str, button_mode: GizmoMode| {
            let session = session.clone();
            let tip = crate::actions::tip(&tr(label), command, cx);
            ui::bar_button(id, icon, None, mode == button_mode, move |_, _, cx| {
                session.update(cx, |session, cx| session.set_gizmo_mode(button_mode, cx));
            })
            .tooltip(ui::tooltip(tip))
        };
        let view_button = |id: &'static str, icon: &'static str, label: &'static str, command: &'static str, button_mode: ViewMode| {
            let session = session.clone();
            ui::bar_button(id, icon, None, view_mode == button_mode, move |_, _, cx| {
                session.update(cx, |session, cx| session.set_view_mode(button_mode, cx));
            })
            .tooltip(ui::tooltip(crate::actions::tip(&tr(label), command, cx)))
        };
        // The commands of the viewport, in the bar above the tabs (after Play),
        // in groups divided by a thin line.
        let group = || div().flex().flex_none().items_center().gap_0p5();
        let _ = (paused, ejected);
        div()
            .id("viewport-toolbar")
            .flex()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .items_center()
            .gap_1()
            .whitespace_nowrap()
            .child(
                group()
                    .child(mode_button("gizmo-move", "move", "Move", "viewport.translate", GizmoMode::Translate))
                    .child(mode_button("gizmo-rotate", "rotate", "Rotate", "viewport.rotate", GizmoMode::Rotate))
                    .child(mode_button("gizmo-scale", "scale", "Scale", "viewport.scale", GizmoMode::Scale))
                    // World or local axes, as the globe of the usual bar.
                    .child({
                        let session = session.clone();
                        let text = if local { tr("Local axes: the handles follow the object. Click for the axes of the world") } else { tr("World axes. Click for the axes of the object") };
                        ui::bar_button("gizmo-space", if local { "axes-local" } else { "axes-world" }, None, local, move |_, _, cx| {
                            session.update(cx, |session, cx| session.toggle_gizmo_space(cx));
                        })
                        .tooltip(ui::tooltip(crate::actions::tip(&text, "viewport.gizmo_space", cx)))
                    }),
            )
            .when(density < Density::Overflow, |this| {
                this.child(ui::bar_separator()).child(group().children(SnapKind::ALL.map(|kind| snap_control(session.clone(), kind, snap, snap_steps, density))))
            })
            .child(ui::bar_separator())
            .child(
                group()
                    .when(density < Density::Overflow, |this| {
                        this.child(view_button("view-lit", "lit", "Lit", "viewport.lit", ViewMode::Lit))
                            .child(view_button("view-unlit", "unlit", "Unlit", "viewport.unlit", ViewMode::Unlit))
                            .child(view_button("view-wireframe", "wireframe", "Wireframe", "viewport.wireframe", ViewMode::Wireframe))
                    })
                    // The other ways to look at the level (buffers, Patina, complexity…).
                    .child(visualize_menu(session.clone(), view_mode, &view_modes, density))
                    // Only with the Patina Overview: the final image in the middle, or only the tiles.
                    .when(view_mode == ViewMode::Visualize(oxide_protocol::visualization::Visualization::PatinaOverview), |this| {
                        let tip = crate::actions::tip(&tr("Show the final image in the middle of the Overview"), "viewport.overview_final", cx);
                        this.child(
                            ui::bar_button("overview-final", "overview-final", None, overview_final, |_, _, cx| crate::cvars::toggle_overview_final(cx))
                                .tooltip(ui::tooltip(tip)),
                        )
                    }),
            )
            .child(ui::bar_separator())
            .child(
                group()
                    // Game View (G): the scene without actor icons and grid.
                    .when(!playing, |this| {
                        let session = session.clone();
                        let tip = crate::actions::tip(&tr("Game View: hide actor icons, grid, selection outline and radii"), "viewport.game_view", cx);
                        this.child(
                            ui::bar_button("game-view", "game-view", None, game_view, move |_, _, cx| {
                                session.update(cx, |session, cx| session.toggle_game_view(cx));
                            })
                            .tooltip(ui::tooltip(tip)),
                        )
                    })
                    // Look Through: with a camera selected, or while looking through one.
                    .when(!playing && (looking || camera_selected), |this| {
                        let session = session.clone();
                        let text = if looking { tr("Back to the editor's own view") } else { tr("Look through the selected camera") };
                        let tip = crate::actions::tip(&text, "viewport.look_through", cx);
                        this.child(
                            ui::bar_button("look-through", "look-through", None, looking, move |_, _, cx| {
                                session.update(cx, |session, cx| session.toggle_look_through(cx));
                            })
                            .tooltip(ui::tooltip(tip)),
                        )
                    })
                    .child(show_menu(session.clone(), density))
                    .child(weather_menu(density, cx))
                    .child(stats_menu(session.clone(), density)),
            )
            .child(ui::bar_separator())
            .child(
                group()
                    .child(self.speed_control(density, cx))
                    .child(quality_menu(session.clone(), cx))
                    .when(density == Density::Overflow, |this| this.child(overflow_menu(session.clone()))),
            )
            .child(div().flex_1())
            // Preview Weather says so until it is turned off.
            .children(weather_preview(cx).filter(|_| density < Density::Overflow).map(|preset| {
                let name = preset_name(&preset, cx);
                div()
                    .id("weather-preview-badge")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .bg(rgb(oxide_protocol::icon_colors::SKY))
                    .text_sm()
                    .text_color(rgb(0x111111))
                    .cursor_pointer()
                    .child(crate::i18n::trf("Previewing {name}", &[("name", &name)]))
                    .tooltip(ui::tooltip(crate::actions::tip(&tr("Preview Weather is on: the level keeps its own weather. Click to turn it off"), "viewport.preview_weather_off", cx)))
                    .on_click(|_, _, cx| send_weather_preview(None, cx))
            }))
    }
}

/// The bar above the tabs of the level: Play or
/// Pause, during Play Stop and Eject, as icons; then the commands of the viewport.
pub fn play_toolbar(cx: &mut gpui::App) -> gpui::AnyElement {
    let session = Session::global(cx);
    let state = session.read(cx);
    let (playing, paused, ejected, connected) = (state.playing, state.paused, state.ejected, state.state.is_connected());
    let state_stats = state.stats.filter(|_| connected);
    let (icon, label) = match (playing, paused) {
        (false, _) => ("play", tr("Play")),
        (true, true) => ("play", tr("Resume")),
        (true, false) => ("pause", tr("Pause")),
    };
    let toggle = session.clone();
    let stop = session.clone();
    let eject = session.clone();
    let (eject_icon, eject_tip) = if ejected {
        ("possess", "Possess: go back to the game's camera and controls")
    } else {
        ("eject", "Eject: leave the game's camera and fly around while it keeps running")
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .px_2()
        .py(px(ui::BAR_PADDING_Y))
        .bg(rgb(if playing { 0x2a3a24 } else { ui::HEADER_BG }))
        .border_b_1()
        .border_color(rgb(ui::BORDER))
        // Play stands out: green, with its name in bold.
        .child(
            div()
                .id("play")
                .tooltip_show_delay(ui::TOOLTIP_DELAY)
                .flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .h(px(ui::BAR_HEIGHT))
                .px(px(12.))
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(PLAY_BORDER))
                .bg(rgb(PLAY_BG))
                .hover(|style| style.bg(rgb(PLAY_HOVER)))
                .cursor_pointer()
                .text_base()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(rgb(0xffffff))
                .child(crate::icons::icon(icon, PLAY_ICON, ui::BAR_ICON))
                .child(label.clone())
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |session, cx| if playing { session.set_paused(!paused, cx) } else { session.play(cx) });
                })
                .tooltip(ui::tooltip(crate::actions::tip(&label, "play.toggle", cx)))
                .when(!connected, |this| this.opacity(0.4)),
        )
        .when(playing, |this| {
            this.child(
                ui::bar_button("stop", "stop", None, false, move |_, _, cx| stop.update(cx, |session, cx| session.stop(cx)))
                    .tooltip(ui::tooltip(crate::actions::tip(&tr("Stop"), "play.stop", cx))),
            )
            .child(
                ui::bar_button("eject", eject_icon, None, ejected, move |_, _, cx| eject.update(cx, |session, cx| session.toggle_eject(cx)))
                    .tooltip(ui::tooltip(crate::actions::tip(&tr(eject_tip), "play.eject", cx))),
            )
        })
        // How many play, and on what network.
        .child(players_menu(session.clone(), playing, cx))
        // What the level does by itself, without a player in it.
        .when(!playing, |this| {
            let simulate = session.clone();
            let tip = crate::actions::tip(&tr("Simulate: run the level without a player and fly around it"), "play.simulate", cx);
            this.child(
                ui::bar_button("simulate", "simulate", None, false, move |_, _, cx| simulate.update(cx, |session, cx| session.simulate(cx)))
                    .tooltip(ui::tooltip(tip)),
            )
        })
        .when(!playing, |this| this.child(compile_button(session.clone(), cx)))
        .child(ui::bar_divider())
        .children(viewport_bar(cx))
        // At the far right, one above the other: frames per second and the time
        // of a frame, coloured by how good they are (the entities are counted in
        // the Outliner). A fixed width: the bar stays still as they change.
        .children(state_stats.map(|stats| {
            let fps = stats.fps.map(|fps| (format!("{fps:.0} FPS"), frame_color(1000. / fps.max(0.001)))).unwrap_or_else(|| ("– FPS".to_owned(), ui::TEXT_DIM));
            let frame = stats.frame_time.map(|ms| (format!("{ms:.1} ms"), frame_color(ms)));
            div()
                .flex()
                .flex_none()
                .flex_col()
                .items_end()
                .w(px(STATS_WIDTH))
                .ml_2()
                .text_xs()
                .line_height(px(14.))
                .child(div().text_color(rgb(fps.1)).child(fps.0))
                .children(frame.map(|(text, color)| div().text_color(rgb(color)).child(text)))
        }))
        .into_any_element()
}

/// The commands of the viewport, for the bar above the tabs.
fn viewport_bar(cx: &mut gpui::App) -> Option<gpui::AnyElement> {
    let viewport = cx.try_global::<super::Panels>()?.viewport.clone();
    Some(viewport.update(cx, |panel, cx| panel.toolbar(cx).into_any_element()))
}

/// The preset of the editor's Preview Weather (`None` = off).
#[derive(Default)]
struct WeatherPreviewState(Option<String>);

impl gpui::Global for WeatherPreviewState {}

/// The preset the viewport previews, if any.
pub fn weather_preview(cx: &gpui::App) -> Option<String> {
    cx.try_global::<WeatherPreviewState>().and_then(|state| state.0.clone())
}

/// Remembers the preview (the game was told already).
pub fn set_weather_preview(preset: Option<String>, cx: &mut gpui::App) {
    cx.set_global(WeatherPreviewState(preset));
    Session::global(cx).update(cx, |_, cx| cx.notify());
}

/// Turns Preview Weather on (with a preset) or off, in the editor and in the game.
pub fn send_weather_preview(preset: Option<String>, cx: &mut gpui::App) {
    set_weather_preview(preset.clone(), cx);
    if let Ok(client) = crate::control::client(cx) {
        cx.background_executor()
            .spawn(async move {
                let request = oxide_protocol::weather::PreviewParams { preset };
                let _ = client.call(oxide_protocol::weather::methods::PREVIEW, serde_json::to_value(request).ok());
            })
            .detach();
    }
}

fn preset_name(path: &str, cx: &gpui::App) -> String {
    let content = crate::project::ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir());
    crate::control_weather::read_preset(content.as_deref(), path).map(|p| p.name).unwrap_or_else(|_| path.rsplit('/').next().unwrap_or(path).to_string())
}

/// "Weather": Preview Weather, a preset shown in the viewport without changing the
/// level (the engine's presets, then the project's).
fn weather_menu(density: Density, cx: &gpui::App) -> impl IntoElement {
    use gpui_component::button::Button;
    use crate::bar_menu::BarMenu as _;
    use gpui_component::menu::PopupMenuItem;
    use gpui_component::{Selectable, Sizable};

    let current = weather_preview(cx);
    let button = Button::new("view-weather")
        .icon(crate::icons::component("preview-weather"))
        .label(menu_label("Weather ▾", density))
        .with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75))).h(px(BAR_HEIGHT)).text_sm()
        .selected(current.is_some())
        .bar_menu(move |mut menu, _, cx| {
            let content = crate::project::ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir());
            let rows = crate::control_weather::list_presets(content.as_deref());
            let current = weather_preview(cx);
            menu = menu.item(PopupMenuItem::new(tr("Level Weather")).checked(current.is_none()).on_click(|_, _, cx| send_weather_preview(None, cx))).separator();
            let mut engine = true;
            for row in rows {
                if engine && !row.engine {
                    menu = menu.separator();
                    engine = false;
                }
                let path = row.path.clone();
                let label: SharedString = if row.engine { tr(row.icon.label()) } else { row.name.clone().into() };
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .icon(crate::icons::component(&format!("weather-{}", row.icon.id())))
                        .checked(current.as_deref() == Some(row.path.as_str()))
                        .on_click(move |_, _, cx| send_weather_preview(Some(path.clone()), cx)),
                );
            }
            menu
        });
    let tip = crate::actions::tip(&tr("Preview Weather: show a weather in the viewport without changing the level"), "viewport.preview_weather_off", cx);
    ui::with_tooltip("view-weather-tip", button, tip)
}

/// "Players": how many play when Play begins, and how bad the network between them is. The
/// number is shown when it is not one; the network can be changed while they play.
fn players_menu(session: gpui::Entity<Session>, playing: bool, cx: &gpui::App) -> impl IntoElement + use<> {
    use crate::bar_menu::BarMenu as _;
    use crate::session::players::{MOST_PLAYERS, NETWORKS};
    use gpui_component::button::Button;
    use gpui_component::menu::PopupMenuItem;
    use gpui_component::{Selectable, Sizable};

    let players = session.read(cx).play_players();
    let label: SharedString = if players > 1 { format!("{players} ▾").into() } else { "▾".into() };
    let button = Button::new("play-players")
        .icon(crate::icons::component("players"))
        .label(label)
        .with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75)))
        .h(px(BAR_HEIGHT))
        .text_sm()
        .selected(players > 1)
        .bar_menu(move |mut menu, _, cx| {
            let (players, network) = {
                let session = session.read(cx);
                (session.play_players(), session.play_network())
            };
            menu = menu.label(tr("Number of Players"));
            for number in [1, 2, 3, 4, MOST_PLAYERS] {
                let label: SharedString = match number {
                    1 => tr("One Player"),
                    _ => trf("{count} Players", &[("count", &number)]).into(),
                };
                let session = session.clone();
                let item = PopupMenuItem::new(label).checked(players == number).disabled(playing);
                menu = menu.item(item.on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_play_players(number, cx))));
            }
            menu = menu.separator().label(tr("Network Between Them"));
            for kind in &NETWORKS {
                let session = session.clone();
                let item = PopupMenuItem::new(tr(kind.label)).checked(network == kind.slow);
                menu = menu.item(item.on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_play_network(kind.slow, cx))));
            }
            menu
        });
    let tip = crate::actions::tip(&tr("Players: how many play when Play begins, each in a window of their own, and the network between them"), "play.toggle", cx);
    ui::with_tooltip("play-players-tip", button, tip)
}

/// "Compile": the icon tells whether the code is up to date, changed or has errors.
fn compile_button(session: gpui::Entity<Session>, cx: &gpui::App) -> impl IntoElement {
    use crate::session::Code;
    // As Play, in Oxide's orange: brighter when the code has changed, red when
    // the last compile failed.
    let (background, border, label, tip) = match session.read(cx).level().code {
        Code::UpToDate => (COMPILE_BG, COMPILE_BORDER, tr("Compile"), tr("Compile: the code is up to date")),
        Code::Changed => (COMPILE_CHANGED_BG, COMPILE_CHANGED_BORDER, tr("Compile"), tr("Compile: the code has changed")),
        Code::Compiling(_) => (COMPILE_BG, COMPILE_BORDER, tr("Compiling…"), tr("Compiling…")),
        Code::Failed(_) => (COMPILE_FAILED_BG, COMPILE_FAILED_BORDER, tr("Compile"), tr("Compile: the last one failed")),
    };
    let busy = session.read(cx).is_building();
    let tip = crate::actions::tip(&tip, "game.restart", cx);
    div()
        .id("compile")
        .tooltip_show_delay(ui::TOOLTIP_DELAY)
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(px(BAR_HEIGHT))
        .px(px(12.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(border))
        .bg(rgb(background))
        .when(!busy, |this| this.cursor_pointer().hover(|style| style.border_color(rgb(0xffffff))))
        .text_base()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(rgb(0xffffff))
        .child(crate::icons::icon("compile", 0xffffff, BAR_ICON))
        .child(label)
        .on_click(move |_, _, cx| {
            if !busy {
                session.update(cx, |session, cx| session.compile(cx));
            }
        })
        .when(busy, |this| this.opacity(0.6))
        .tooltip(ui::tooltip(tip))
}

/// A thin notice above the viewport, with its buttons.
fn notice_bar(session: gpui::Entity<Session>, notice: &crate::session::level::Notice) -> gpui::AnyElement {
    use crate::session::level::Notice;
    let recovery = *notice == Notice::Recovery;
    let text = if recovery {
        tr("The editor closed with unsaved changes to this level.")
    } else {
        tr("The level was reloaded after an error.")
    };
    let close = session.clone();
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .bg(rgb(0x3a3320))
        .border_b_1()
        .border_color(rgb(ui::BORDER))
        .text_sm()
        .child(text)
        .child(if recovery {
            ui::tool_button("notice-recover", tr("Recover"), true, move |_, _, cx| session.update(cx, |session, cx| session.recover_saved_copy(cx)))
        } else {
            ui::tool_button("notice-log", tr("Show Log"), false, |_, _, cx| crate::workspace::OutputDrawer::reveal(cx))
        })
        .child(div().flex_1())
        .child(ui::tool_button("notice-close", if recovery { tr("Discard") } else { "✕".into() }, false, move |_, _, cx| {
            close.update(cx, |session, cx| session.dismiss_notice(cx))
        }).when(!recovery, |this| this.tooltip(ui::tooltip(tr("Dismiss")))))
        .into_any_element()
}

/// The project uses another engine version: it can be updated from here.
fn other_version(session: gpui::Entity<Session>, title: SharedString) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .max_w(px(520.))
        .text_color(rgb(ui::TEXT))
        .child(div().text_base().child(title))
        .child(div().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("Update it to open it here. Your levels and assets stay as they are.")))
        .child(div().flex().child(ui::tool_button("project-update", tr("Update Project"), true, move |_, _, cx| {
            if let Err(err) = session.update(cx, |session, cx| session.update_project(cx)) {
                crate::toasts::Toast::error(tr("The project could not be updated")).text(format!("{err:#}")).show(cx);
            }
        })))
        .into_any_element()
}

/// The level cannot be shown: why, with the last lines of the log.
fn level_problem(session: gpui::Entity<Session>, cx: &gpui::App) -> gpui::AnyElement {
    let state = session.read(cx);
    if matches!(state.state, GameState::Incompatible(_)) {
        return other_version(session.clone(), state.status().0);
    }
    let lines = state.log.last_problems(6);
    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .max_w(px(760.))
        .text_color(rgb(ui::TEXT))
        .child(div().text_base().child(state.status().0))
        .when(!lines.is_empty(), |this| {
            this.child(
                div()
                    .flex()
                    .flex_col()
                    .p_2()
                    .rounded(px(4.))
                    .bg(rgb(0x141414))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .children(lines.into_iter().map(|line| div().w_full().overflow_hidden().text_ellipsis().whitespace_nowrap().child(line))),
            )
        })
        .child(
            div()
                .flex()
                .gap_2()
                .child(ui::tool_button("level-retry", tr("Try Again"), true, move |_, _, cx| session.update(cx, |session, cx| session.try_again(cx))))
                .child(ui::tool_button("level-log", tr("Open Log"), false, |_, _, cx| crate::workspace::OutputDrawer::reveal(cx))),
        )
        .into_any_element()
}

/// Colour of the viewport border during Play-In-Editor.
const PLAYING_COLOR: u32 = 0x7fc84a;
/// And when detached from the game's camera.
const EJECTED_COLOR: u32 = 0x4aa8ff;
/// Border thickness: the game window shrinks by that much to
/// let it show.
const PLAYING_BORDER: f32 = 3.;

/// The quality button when the resolution is reduced.
const REDUCED_COLOR: u32 = 0xe8c14a;

panel_presentation!(ViewportPanel, PanelKind::Viewport);

impl BasePanel for ViewportPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Viewport.name()
    }

    fn set_active(&mut self, active: bool, _window: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        if !active {
            Session::global(cx).read(cx).viewport.hide();
        }
        cx.notify();
    }

    fn on_added_to(&mut self, _group: gpui::WeakEntity<TabGroup>, _window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
    }

    fn on_removed(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        Session::global(cx).read(cx).viewport.hide();
    }
}

impl Render for ViewportPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Session::global(cx);
        // A click in the game does not go through the editor, but takes the keyboard from it:
        // open menus close as with a click outside.
        if let Some(click) = session.update(cx, |session, _| session.context_click.take()) {
            let panel = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.menu_asked = false;
                    panel.open_menu(click, window, cx);
                });
            });
        }
        if let Some(bounds) = self.game_bounds.get()
            && let Some((entity, at)) = session.update(cx, |session, _| session.menu_asked.take())
        {
            let at = [at[0] * f32::from(bounds.size.width), at[1] * f32::from(bounds.size.height)];
            let panel = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.menu_asked = true;
                    panel.open_menu(oxide_protocol::ContextClick { entity, at }, window, cx);
                });
            });
        }
        let opening = self.menu.is_some() && (self.menu_asked || self.menu_opened.elapsed() < MENU_ACTIVATION);
        if !window.is_window_active() && !opening {
            self.speed_open = false;
            // After drawing: the key re-reads the panel, and at the first paint
            // of a window GPUI has no contexts yet and panics.
            window.defer(cx, |window, cx| {
                let menu_open = window.context_stack().iter().any(|context| context.contains("PopupMenu"));
                if menu_open && let Ok(escape) = gpui::Keystroke::parse("escape") {
                    window.dispatch_keystroke(escape, cx);
                }
            });
        }
        // The wheel also moves the slider.
        let speed = session.read(cx).camera_speed.log2();
        if (self.speed_slider.read(cx).value().start() - speed).abs() > 0.03 {
            self.speed_slider.update(cx, |slider, cx| slider.set_value(speed, window, cx));
        }
        let connected = session.read(cx).level_shown();
        let window_id = window.window_handle().window_id();
        let blocked = Workspace::viewport_hidden(window_id, cx);
        let problem = !connected && session.read(cx).state.is_problem();
        let placeholder: SharedString = if problem {
            "".into()
        } else if !connected {
            session.read(cx).status().0
        } else if blocked {
            tr("Viewport paused while the editor shows something on top")
        } else {
            "".into()
        };
        let viewport = session.read(cx).viewport.clone();
        let active = self.active;
        let game_bounds = self.game_bounds.clone();
        let drop_bounds = self.game_bounds.clone();
        let object_bounds = self.game_bounds.clone();
        let playing = session.read(cx).playing;
        let border = if session.read(cx).ejected { EJECTED_COLOR } else { PLAYING_COLOR };
        let speed_open = self.speed_open;
        let density = self.density.clone();
        let panel = cx.entity().downgrade();

        div()
            .track_focus(&self.focus)
            .key_context("Viewport")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::DARK_BG))
            .text_color(rgb(ui::TEXT))
            .children(session.read(cx).notice().cloned().map(|notice| notice_bar(session.clone(), &notice)))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    // During Play the viewport has a coloured border.
                    .when(playing, |this| {
                        this.child(div().absolute().top_0().left_0().size_full().border_3().border_color(rgb(border)))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(ui::TEXT_DIM))
                    .text_sm()
                    .child(placeholder)
                    .when(problem, |this| this.child(level_problem(session.clone(), cx)))
                    // A Content Browser asset dropped here enters the scene
                    // at the point under the cursor.
                    .drag_over::<DraggedAsset>(|style, _, _, _| style.border_2().border_color(rgb(ui::ACCENT)))
                    // And an entry of the Add menu.
                    .drag_over::<DraggedObject>(|style, _, _, _| style.border_2().border_color(rgb(ui::ACCENT)))
                    .on_drop(move |object: &DraggedObject, window, cx| {
                        let point = object_bounds.get().map(|bounds| fraction(bounds, window.mouse_position()));
                        let kind = object.kind;
                        Session::global(cx).update(cx, |session, cx| session.create_entity(kind, None, point.map(Spot::Viewport), cx));
                    })
                    // A material over the level: the game outlines the mesh that would take it.
                    .on_drag_move({
                        let viewport = viewport.clone();
                        move |event: &gpui::DragMoveEvent<DraggedAsset>, window, cx| {
                            let material = matches!(event.drag(cx).kind, oxide_project::AssetKind::Material | oxide_project::AssetKind::MaterialInstance);
                            let point = (material && event.bounds.contains(&event.event.position))
                                .then(|| physical_point(event.bounds, event.event.position, window.scale_factor()));
                            viewport.set_drop_point(point);
                        }
                    })
                    .on_drop(move |asset: &DraggedAsset, window, cx| {
                        let point = drop_bounds.get().map(|bounds| fraction(bounds, window.mouse_position()));
                        let path = asset.path.clone();
                        let placeable = places(asset.kind);
                        // A graph material goes onto the mesh under the cursor. The
                        // game looks for it in physical pixels, not in fractions.
                        if matches!(asset.kind, oxide_project::AssetKind::Material | oxide_project::AssetKind::MaterialInstance) {
                            Session::global(cx).read(cx).viewport.set_drop_point(None);
                            if let Some(bounds) = drop_bounds.get() {
                                crate::material::assign_at(path, physical_point(bounds, window.mouse_position(), window.scale_factor()), cx);
                            }
                            return;
                        }
                        Session::global(cx).update(cx, |session, cx| {
                            if placeable {
                                session.spawn_asset(path, point.map(Spot::Viewport), None, cx);
                            } else {
                                session.log.editor(
                                    crate::log::Level::Warn,
                                    crate::i18n::trf("{path}: only actors, glTF scenes, splats, sounds and UI documents can be placed in the level", &[("path", &path)]),
                                );
                                cx.notify();
                            }
                        });
                    })
                    .child(bounds_tracker(PanelKind::Viewport))
                    .child(
                        canvas(
                            move |bounds, window, cx| {
                                let Some(hwnd) = win32::hwnd_of(window) else { return };
                                let window_id = window.window_handle().window_id();
                                // The state must be recomputed at every paint: the
                                // panel may have just moved to another
                                // window, or a drag may have just ended.
                                // Dragging the speed slider is not carrying an
                                // asset: the game stays in view.
                                // Nor is an asset: the level stays in view to see where it
                                // goes (GPUI holds the mouse from the press, so the drop
                                // arrives also over the game window).
                                let asset_drag = content_browser::asset_drag_active(cx);
                                let dragging = cx.has_active_drag() && !speed_open && !asset_drag;
                                if !asset_drag {
                                    viewport.set_drop_point(None);
                                }
                                let visible = active && connected && !dragging && !Workspace::viewport_hidden(window_id, cx);
                                Workspace::track_viewport(bounds, window, cx);
                                game_bounds.set(Some(bounds));
                                let wanted = Density::for_width(bounds.size.width.into());
                                if density.replace(wanted) != wanted {
                                    // Cannot redraw while drawing.
                                    let panel = panel.clone();
                                    window.on_next_frame(move |_, cx| {
                                        panel.update(cx, |_, cx| cx.notify()).ok();
                                    });
                                }
                                let mut bounds = bounds;
                                if playing {
                                    let inset = px(PLAYING_BORDER);
                                    bounds.origin.x += inset;
                                    bounds.origin.y += inset;
                                    bounds.size.width = (bounds.size.width - inset * 2.).max(px(1.));
                                    bounds.size.height = (bounds.size.height - inset * 2.).max(px(1.));
                                }
                                // The Output Log drawer slides over the viewport, as
                                // in another engine: the game keeps its size and is only
                                // clipped where the drawer is.
                                let clip = crate::workspace::OutputDrawer::cover_top(window, cx).filter(|top| *top < bounds.bottom());
                                viewport.update(hwnd, bounds, window.scale_factor(), visible, clip);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    // Over the game: after the canvas, which marks the viewport.
                    .children(self.light_controls.render(cx).filter(|_| connected && !blocked))
                    .children(self.menu.as_ref().map(ContextMenu::render)),
            )
    }
}

/// The label of a bar menu: without room only the arrow is left.
fn menu_label(label: &'static str, density: Density) -> SharedString {
    if density == Density::Full { tr(label) } else { "▾".into() }
}

/// A point of the window as a part of `bounds`, from 0 to 1.
fn fraction(bounds: gpui::Bounds<gpui::Pixels>, position: gpui::Point<gpui::Pixels>) -> [f32; 2] {
    let x = f32::from(position.x - bounds.origin.x) / f32::from(bounds.size.width).max(1.);
    let y = f32::from(position.y - bounds.origin.y) / f32::from(bounds.size.height).max(1.);
    [x.clamp(0., 1.), y.clamp(0., 1.)]
}

/// A point of the window in physical pixels from the corner of `bounds`, as
/// the game measures its viewport.
fn physical_point(bounds: gpui::Bounds<gpui::Pixels>, position: gpui::Point<gpui::Pixels>, scale: f32) -> [f32; 2] {
    [f32::from(position.x - bounds.origin.x) * scale, f32::from(position.y - bounds.origin.y) * scale]
}

/// Assets a drop on the viewport places in the level: glTFs become
/// instances, sounds Audio Emitters, splats Gaussian Splats, UI documents
/// widgets, AI queries Query Testers, procedural graphs what they make.
pub fn places(kind: oxide_project::AssetKind) -> bool {
    use oxide_project::AssetKind;
    matches!(kind, AssetKind::Gltf | AssetKind::Audio | AssetKind::Ui | AssetKind::Splat | AssetKind::Actor | AssetKind::AiQuery | AssetKind::ProceduralGraph)
}

/// Whether the viewport takes this asset: one it places, or a material it
/// puts on the mesh under the pointer.
pub fn accepts_drop(kind: oxide_project::AssetKind) -> bool {
    use oxide_project::AssetKind;
    places(kind) || matches!(kind, AssetKind::Material | AssetKind::MaterialInstance)
}

/// The "Show" menu: visual aids over the scene.
fn show_menu(session: gpui::Entity<Session>, density: Density) -> impl IntoElement {
    use crate::session::ShowItem;
    use gpui_component::Sizable;
    use gpui_component::button::Button;
    use crate::bar_menu::BarMenu as _;
    use gpui_component::menu::PopupMenuItem;

    let button = Button::new("view-show")
        .icon(crate::icons::component("show"))
        .label(menu_label("Show ▾", density))
        .with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75))).h(px(BAR_HEIGHT)).text_sm()
        .bar_menu(move |menu, _, cx| {
            // Each entry has its icon on the left and the check on the right.
            let mut menu = menu.check_side(gpui_component::Side::Right);
            for item in ShowItem::ALL {
                let shown = session.read(cx).shows(item);
                let session = session.clone();
                let label = tr(item.label());
                let id = SharedString::from(format!("view-show-{}", item.key()));
                menu = menu.item(
                    PopupMenuItem::element(move |_, _| div().id(id.clone()).child(label.clone()).tooltip(ui::tooltip(tr(item.tooltip()))))
                        .accessibility_label(tr(item.label()))
                        .icon(crate::icons::component(item.icon()))
                        .checked(shown)
                        .on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_show(item, !shown, cx))),
                );
            }
            menu
        });
    ui::with_tooltip("view-show-tip", button, tr("Show or hide actor icons, selection outline, sound radii, colliders, navmesh, what the AI sees and knows, zones and their weights, grid and gizmo"))
}

fn speed_text(speed: f32) -> String {
    if speed < 10. { format!("{speed:.1}") } else { format!("{speed:.0}") }
}

/// How the viewport is drawn: anti-aliasing, quality and resolution. With a
/// reduced resolution the button is yellow: the grainy image is a choice.
fn quality_menu(session: Entity<Session>, cx: &gpui::App) -> impl IntoElement {
    use gpui_component::button::Button;
    use crate::bar_menu::BarMenu as _;
    use gpui_component::menu::{PopupMenu, PopupMenuItem};
    use gpui_component::Sizable;

    const ANTI_ALIASING: [(&str, ViewAntiAliasing); 6] = [
        ("As in Game", ViewAntiAliasing::Scene),
        ("Off", ViewAntiAliasing::Off),
        ("FXAA", ViewAntiAliasing::Fxaa),
        ("SMAA", ViewAntiAliasing::Smaa),
        ("TAA", ViewAntiAliasing::Taa),
        ("TSR", ViewAntiAliasing::Tsr),
    ];
    const LEVELS: [(&str, QualityLevel); 3] = [("High", QualityLevel::High), ("Medium", QualityLevel::Medium), ("Low", QualityLevel::Low)];
    type LevelField = fn(&mut ViewQuality) -> &mut QualityLevel;
    const GROUPS: [(&str, LevelField); 3] = [
        ("Textures", |quality| &mut quality.textures),
        ("Shadows", |quality| &mut quality.shadows),
        ("Effects", |quality| &mut quality.effects),
    ];

    /// An entry checked if it is the current one.
    fn choice(menu: PopupMenu, label: SharedString, session: &Entity<Session>, current: ViewQuality, wanted: ViewQuality) -> PopupMenu {
        let session = session.clone();
        menu.item(
            PopupMenuItem::new(label)
                .checked(current == wanted)
                .on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_view_quality(wanted, cx))),
        )
    }

    let resolution = crate::settings::Settings::global(cx).view_quality.resolution;
    let reduced = resolution != ViewQuality::AUTOMATIC && resolution < 100;
    let mut icon = crate::icons::component("view-quality");
    if reduced {
        icon = icon.text_color(rgb(REDUCED_COLOR));
    }
    let button = Button::new("view-quality")
        .icon(icon)
        .when(reduced, |this| {
            this.label(format!("{resolution}%"))
                .text_color(rgb(REDUCED_COLOR))
                .border_1()
                .border_color(rgb(REDUCED_COLOR))
        })
        .with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75))).h(px(BAR_HEIGHT)).text_sm()
        .bar_menu(move |mut menu, window, cx| {
            let current = crate::settings::Settings::global(cx).view_quality;
            {
                let session = session.clone();
                menu = menu.submenu(tr("Anti-Aliasing"), window, cx, move |mut menu, _, _| {
                    for (label, wanted) in ANTI_ALIASING {
                        let session = session.clone();
                        menu = menu.item(
                            PopupMenuItem::new(tr(label))
                                .checked(current.anti_aliasing == wanted)
                                .on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_view_quality(current.with_anti_aliasing(wanted), cx))),
                        );
                    }
                    menu
                });
            }
            for (label, field) in GROUPS {
                let session = session.clone();
                menu = menu.submenu(tr(label), window, cx, move |mut menu, _, _| {
                    for (label, level) in LEVELS {
                        let mut wanted = current;
                        *field(&mut wanted) = level;
                        menu = choice(menu, tr(label), &session, current, wanted);
                    }
                    menu
                });
            }
            menu = menu.separator().label(tr("Resolution Scale"));
            for percent in ViewQuality::RESOLUTIONS {
                let label = if percent == ViewQuality::AUTOMATIC { tr("Automatic") } else { format!("{percent}%").into() };
                menu = choice(menu, label, &session, current, ViewQuality { resolution: percent, ..current });
            }
            menu
        });
    ui::with_tooltip("view-quality-tip", button, tr("Viewport rendering: anti-aliasing, quality and resolution"))
}

/// The name of a snap, as its button and its menu say it.
fn snap_label(kind: SnapKind) -> &'static str {
    match kind {
        SnapKind::Translate => "Grid Snap",
        SnapKind::Rotate => "Rotation Snap",
        SnapKind::Scale => "Scale Snap",
    }
}

/// A snap: the icon turns it on or off, the step next to it
/// opens the menu with every step (picking one turns the snap on).
fn snap_control(session: gpui::Entity<Session>, kind: SnapKind, snap: Snap, steps: [f32; 3], density: Density) -> impl IntoElement {
    use gpui_component::button::Button;
    use crate::bar_menu::BarMenu as _;
    use gpui_component::menu::PopupMenuItem;
    use gpui_component::{Selectable, Sizable};

    let (id, icon, menu_id, tip_id, hint) = match kind {
        SnapKind::Translate => ("snap-move", "snap-grid", "snap-move-step", "snap-move-step-tip", "Grid snap for moving: turn it on or off"),
        SnapKind::Rotate => ("snap-rotate", "snap-angle", "snap-rotate-step", "snap-rotate-step-tip", "Rotation snap: turn it on or off"),
        SnapKind::Scale => ("snap-scale", "snap-scale", "snap-scale-step", "snap-scale-step-tip", "Scale snap: turn it on or off"),
    };
    let value = kind.get(&snap);
    let step = value.unwrap_or(steps[kind as usize]);
    let toggle_session = session.clone();
    let toggle = ui::bar_button(id, icon, None, value.is_some(), move |_, _, cx| {
        toggle_session.update(cx, |session, cx| session.toggle_snap(kind, cx))
    })
    .tooltip(ui::tooltip(tr(hint)));
    // With little room only the arrow is left: the step is in the menu.
    let label: SharedString = if density < Density::Tight { format!("{} ▾", kind.format(step)).into() } else { "▾".into() };
    let menu = Button::new(menu_id).label(label).with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75))).h(px(BAR_HEIGHT)).text_sm().selected(value.is_some()).bar_menu(move |mut menu, _, cx| {
        let current = session.read(cx).snap;
        let on = kind.get(&current).is_some();
        let chosen = session.read(cx).snap_step(kind);
        let toggle_session = session.clone();
        menu = menu
            .item(PopupMenuItem::new(tr(snap_label(kind))).checked(on).on_click(move |_, _, cx| {
                toggle_session.update(cx, |session, cx| session.toggle_snap(kind, cx))
            }))
            .separator();
        for &option in kind.steps() {
            let session = session.clone();
            menu = menu.item(
                PopupMenuItem::new(kind.format(option))
                    .checked((option - chosen).abs() < 1e-4)
                    .on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_snap_step(kind, option, cx))),
            );
        }
        menu
    });
    div()
        .flex()
        .flex_none()
        .items_center()
        .child(toggle)
        .child(ui::with_tooltip(tip_id, menu, tr("Snap step")))
}

/// The "⋯" menu of a very narrow viewport: what does not fit in the bar.
fn overflow_menu(session: gpui::Entity<Session>) -> impl IntoElement {
    use gpui_component::Sizable;
    use gpui_component::button::Button;
    use crate::bar_menu::BarMenu as _;
    use gpui_component::menu::PopupMenuItem;

    let button = Button::new("view-more").label("⋯").with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75))).h(px(BAR_HEIGHT)).text_sm().bar_menu(move |mut menu, _, cx| {
        for kind in SnapKind::ALL {
            let on = kind.get(&session.read(cx).snap).is_some();
            let session = session.clone();
            menu = menu.item(PopupMenuItem::new(tr(snap_label(kind))).checked(on).on_click(move |_, _, cx| {
                session.update(cx, |session, cx| session.toggle_snap(kind, cx))
            }));
        }
        let session = session.clone();
        menu.separator()
            .item(PopupMenuItem::new(tr("Compile")).on_click(move |_, _, cx| session.update(cx, |session, cx| session.compile(cx))))
    });
    ui::with_tooltip("view-more-tip", button, tr("More"))
}

/// The "Stats" menu: the statistics overlay in the viewport, like
/// the usual `stat unit`, `stat unitgraph` and `stat gpu`; the detail is in the Profiler panel.
fn stats_menu(session: gpui::Entity<Session>, density: Density) -> impl IntoElement {
    use gpui_component::button::Button;
    use crate::bar_menu::BarMenu as _;
    use gpui_component::menu::PopupMenuItem;
    use gpui_component::Sizable;
    use oxide_protocol::profiler::OverlayMode;

    let button = Button::new("view-stats")
        .icon(crate::icons::component("profiler"))
        .label(menu_label("Stats ▾", density))
        .with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75))).h(px(BAR_HEIGHT)).text_sm()
        .bar_menu(move |mut menu, window, cx| {
            let current = session.read(cx).stats_overlay;
            for (label, mode) in [("Off", OverlayMode::Off), ("Unit (frame, game, render, GPU)", OverlayMode::Unit), ("Unit Graph (the same over time)", OverlayMode::UnitGraph), ("GPU passes", OverlayMode::Gpu)] {
                let session = session.clone();
                menu = menu.item(
                    PopupMenuItem::new(tr(label))
                        .checked(current == mode)
                        .on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_stats_overlay(mode, cx))),
                );
            }
            // Where they go: the Editor Preferences' corners, also from here.
            let settings = crate::settings::Settings::global(cx);
            let positions = [
                ("Values Position", "viewport.stats_position", crate::preferences::catalog::CORNERS, serde_json::json!(settings.stats_corner.key())),
                (
                    "Graph Position",
                    "viewport.stats_graph_position",
                    crate::preferences::catalog::GRAPH_CORNERS,
                    serde_json::json!(settings.stats_graph_corner.map_or("with_values", |corner| corner.key())),
                ),
            ];
            menu = menu.separator();
            for (title, key, options, current) in positions {
                menu = menu.submenu(tr(title), window, cx, move |mut menu, _, _| {
                    for (value, label) in options {
                        menu = menu.item(PopupMenuItem::new(tr(label)).checked(current == serde_json::json!(value)).on_click(move |_, _, cx| {
                            // The value comes from the preference's own list: it cannot be refused.
                            crate::preferences::catalog::set(key, &serde_json::json!(value), cx).ok();
                        }));
                    }
                    menu
                });
            }
            menu.separator().item(PopupMenuItem::new(tr("Open Profiler")).on_click(|_, _, cx| {
                let workspace = Workspace::global(cx);
                cx.defer(move |cx| workspace.update(cx, |workspace, cx| workspace.show_panel_now(crate::panels::PanelKind::Profiler, cx)));
            }))
        });
    ui::with_tooltip("view-stats-tip", button, tr("Statistics overlay in the viewport"))
}

/// The "Visualize" menu: first Lit/Unlit/Wireframe, then a submenu per
/// subsystem ("Facet ›", "Patina ›") with its groups inside
/// ("G-Buffer ›", "Surface Cache ›"…), built from the groups the game
/// declares with `oxide.view.modes` ("Patina / Surface Cache"). Active entries
/// are checked and the submenus that contain them have a dot.
fn visualize_menu(
    session: gpui::Entity<Session>,
    view_mode: ViewMode,
    modes: &[oxide_protocol::visualization::VisualizationInfo],
    density: Density,
) -> impl IntoElement {
    use gpui_component::button::Button;
    use crate::bar_menu::BarMenu as _;
    use gpui_component::menu::PopupMenuItem;
    use gpui_component::{Selectable, Sizable};

    // Lit, Unlit and Wireframe have their buttons: this menu holds the other
    // views, and names the one in use.
    let _ = density;
    let label = match view_mode {
        ViewMode::Visualize(id) => modes.iter().find(|info| info.id == id).map(|info| SharedString::from(info.label.clone())),
        _ => None,
    };
    let tree = std::rc::Rc::new(VisualizeNode::build(modes));
    let button = Button::new("view-visualize")
        .icon(crate::icons::component("more-vertical"))
        .when_some(label, |button, label| button.label(label))
        .with_size(gpui_component::Size::Size(px(BAR_ICON / 0.75))).h(px(BAR_HEIGHT)).text_sm()
        .selected(matches!(view_mode, ViewMode::Visualize(_)))
        .bar_menu(move |mut menu, window, cx| {
            let current = session.read(cx).view_mode;
            // Back to the plain view, from a visualization.
            if matches!(current, ViewMode::Visualize(_)) {
                let session = session.clone();
                menu = menu
                    .item(
                        PopupMenuItem::new(tr("Lit"))
                            .icon(crate::icons::component("lit"))
                            .on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_view_mode(ViewMode::Lit, cx))),
                    )
                    .separator();
            }
            tree.fill(menu, session.clone(), current, window, cx)
        });
    ui::with_tooltip("view-visualize-tip", button, tr("More views: lighting and material buffers, shadows, Patina, Facet, shader complexity"))
}

/// A level of the Visualize menu: the direct entries and the submenus, in
/// declaration order.
#[derive(Default)]
struct VisualizeNode {
    items: Vec<(SharedString, ViewMode)>,
    children: Vec<(String, VisualizeNode)>,
}

impl VisualizeNode {
    fn build(modes: &[oxide_protocol::visualization::VisualizationInfo]) -> Self {
        let mut root = VisualizeNode::default();
        for info in modes {
            let mut node = &mut root;
            for part in info.group.split(['/', '·']).map(str::trim).filter(|part| !part.is_empty()) {
                let index = match node.children.iter().position(|(name, _)| name == part) {
                    Some(index) => index,
                    None => {
                        node.children.push((part.to_owned(), VisualizeNode::default()));
                        node.children.len() - 1
                    }
                };
                node = &mut node.children[index].1;
            }
            node.items.push((info.label.clone().into(), ViewMode::Visualize(info.id)));
        }
        root
    }

    fn contains(&self, mode: ViewMode) -> bool {
        self.items.iter().any(|(_, item)| *item == mode) || self.children.iter().any(|(_, child)| child.contains(mode))
    }

    fn fill(
        self: &std::rc::Rc<Self>,
        mut menu: gpui_component::menu::PopupMenu,
        session: gpui::Entity<Session>,
        current: ViewMode,
        window: &mut Window,
        cx: &mut Context<gpui_component::menu::PopupMenu>,
    ) -> gpui_component::menu::PopupMenu {
        use gpui_component::menu::PopupMenuItem;
        for (label, mode) in &self.items {
            let session = session.clone();
            let mode = *mode;
            // The modes with an icon of their own show it, except the active one (the check mark).
            let icon = match mode {
                ViewMode::Visualize(oxide_protocol::visualization::Visualization::ShaderComplexity) => Some("shader-complexity"),
                _ => None,
            };
            menu = menu.item(
                PopupMenuItem::new(label.clone())
                    .when_some(icon.filter(|_| current != mode), |item, icon| item.icon(crate::icons::component(icon)))
                    .checked(current == mode)
                    .on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_view_mode(mode, cx))),
            );
        }
        for index in 0..self.children.len() {
            let (name, child) = &self.children[index];
            let label = if child.contains(current) { format!("● {name}") } else { name.clone() };
            let node = self.clone();
            let session = session.clone();
            // Icons of the subsystems and of the main groups.
            let icon = match name.as_str() {
                "Facet" => Some("facet"),
                "Patina" => Some("patina"),
                "G-Buffer" => Some("texture"),
                "Distance Fields" => Some("snap-grid"),
                "Surface Cache" => Some("buffer"),
                "Final Gather" | "Radiance Cache" => Some("light-point"),
                "Reflections" => Some("probe"),
                "Hardware RT" => Some("visualize"),
                "Virtual Shadow Map" => Some("virtual-shadow"),
                "Optimization" => Some("shader-complexity"),
                _ => None,
            }
            .map(crate::icons::component);
            menu = menu.submenu_with_icon(icon, label, window, cx, move |menu, window, cx| {
                let child = std::rc::Rc::new(node.children[index].1.shallow_clone());
                let current = session.read(cx).view_mode;
                child.fill(menu, session.clone(), current, window, cx)
            });
        }
        menu
    }

    fn shallow_clone(&self) -> Self {
        VisualizeNode {
            items: self.items.clone(),
            children: self.children.iter().map(|(name, child)| (name.clone(), child.shallow_clone())).collect(),
        }
    }
}

/// The icons of the toolbar's menus, in pixels (the same as its buttons, `ui::BAR_ICON`).
const BAR_ICON: f32 = ui::BAR_ICON;
/// The Play button: a green that stands out on the bar.
const PLAY_BG: u32 = 0x2c6e34;
const PLAY_HOVER: u32 = 0x358541;
const PLAY_BORDER: u32 = 0x4a9a52;
const PLAY_ICON: u32 = 0x9ff59f;
/// The Compile button, in Oxide's orange (#DB4316): deeper while the code is
/// up to date, the brand orange when it has changed, red when it failed.
const COMPILE_BG: u32 = 0x8a3412;
const COMPILE_BORDER: u32 = 0xb4471f;
const COMPILE_CHANGED_BG: u32 = 0xdb4316;
const COMPILE_CHANGED_BORDER: u32 = 0xff7a45;
const COMPILE_FAILED_BG: u32 = 0xa82424;
const COMPILE_FAILED_BORDER: u32 = 0xe05a4a;
/// The width of the frame rate and frame time, one above the other: fixed, so
/// the bar does not move as they change.
const STATS_WIDTH: f32 = 64.;
/// The height of the toolbar's buttons and menus.
const BAR_HEIGHT: f32 = ui::BAR_HEIGHT;

/// The colour of a frame time: green within 60 FPS, yellow within 30, red beyond.
fn frame_color(ms: f64) -> u32 {
    if ms <= 1000. / 59. {
        0x6fcf6f
    } else if ms <= 1000. / 29. {
        0xe8c44a
    } else {
        0xe8604a
    }
}
