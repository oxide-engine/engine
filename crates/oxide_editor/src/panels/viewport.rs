//! Il viewport: la finestra nativa del gioco incastrata nel pannello, con
//! sopra la barra di Play/Pausa, modalità del gizmo e stato del gioco.
//!
//! GPUI su Windows disegna con DirectX e non sa comporre viste native: nulla
//! dell'editor può comparire sopra la finestra di gioco. Per questo, durante
//! un trascinamento di schede o con un menu aperto, la finestra di gioco si
//! nasconde e al suo posto resta un segnaposto.

use crate::i18n::tr;
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::session::Session;
use crate::ui;
use crate::win32;
use crate::workspace::Workspace;
use super::content_browser::{self, DraggedAsset};
use gpui::{Bounds, Context, FocusHandle, Pixels, SharedString, Window, canvas, div, prelude::*, px, rgb};
use std::cell::Cell;
use std::rc::Rc;
use gpui_component::dock::{BasePanel, TabGroup};
use oxide_protocol::GizmoMode;
use oxide_protocol::editing::{Snap, ViewMode};

pub struct ViewportPanel {
    focus: FocusHandle,
    active: bool,
    /// Dove sta la finestra del gioco (coordinate della finestra dell'editor):
    /// serve a tradurre il punto di rilascio di un asset.
    game_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl ViewportPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            active: true,
            game_bounds: Rc::new(Cell::new(None)),
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Session::global(cx);
        let state = session.read(cx);
        let paused = state.paused;
        let playing = state.playing;
        let connected = state.state.is_connected();
        let mode = state.gizmo_mode;
        let snap = state.snap;
        let view_mode = state.view_mode;
        let view_modes = state.view_modes.clone();
        let status: SharedString = state.state.label();
        let problem = state.state.is_problem();
        let stats = state.stats.map(|stats| {
            let fps = stats.fps.map(|fps| format!("{fps:.0} FPS")).unwrap_or_else(|| "– FPS".to_owned());
            let frame = stats.frame_time.map(|ms| format!("{ms:.1} ms")).unwrap_or_default();
            let draws = stats.draw_calls.map(|calls| format!(" · {calls} draws")).unwrap_or_default();
            format!("{fps} · {frame} · {} ent{draws}", stats.entities)
        });

        let mode_button = |id: &'static str, label: &'static str, button_mode: GizmoMode| {
            let session = session.clone();
            ui::tool_button(id, tr(label), mode == button_mode, move |_, _, cx| {
                session.update(cx, |session, cx| session.set_gizmo_mode(button_mode, cx));
            })
        };
        let view_button = |id: &'static str, label: &'static str, button_mode: ViewMode| {
            let session = session.clone();
            ui::tool_button(id, tr(label), view_mode == button_mode, move |_, _, cx| {
                session.update(cx, |session, cx| session.set_view_mode(button_mode, cx));
            })
        };
        // Snap come in Unreal: un click accende o spegne, la freccia cambia passo.
        let snap_control = |id: &'static str, icon: &'static str, value: Option<f32>, steps: &'static [f32], unit: &'static str, set: fn(&mut Snap, Option<f32>)| {
            let current = value.unwrap_or(steps[steps.len() / 2]);
            let text = format!("{icon} {}{unit}", trim_number(current));
            let toggle_session = session.clone();
            let cycle_session = session.clone();
            div()
                .flex()
                .child(ui::tool_button(id, text, value.is_some(), move |_, _, cx| {
                    toggle_session.update(cx, |session, cx| {
                        let mut snap = session.snap;
                        set(&mut snap, if value.is_some() { None } else { Some(current) });
                        session.set_snap(snap, cx);
                    })
                }))
                .child(ui::tool_button(SharedString::from(format!("{id}-step")), "▾", false, move |_, _, cx| {
                    cycle_session.update(cx, |session, cx| {
                        let next = steps.iter().copied().find(|step| *step > current + 1e-4).unwrap_or(steps[0]);
                        let mut snap = session.snap;
                        set(&mut snap, Some(next));
                        session.set_snap(snap, cx);
                    })
                }))
        };

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(if playing { 0x2a3a24 } else { ui::HEADER_BG }))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            // Play / Pausa / Stop, come la barra di Unreal.
            .child({
                let session = session.clone();
                let label = match (playing, paused) {
                    (false, _) => tr("▶ Play"),
                    (true, true) => tr("▶ Resume"),
                    (true, false) => tr("⏸ Pause"),
                };
                ui::tool_button("play", label, playing && !paused, move |_, _, cx| {
                    session.update(cx, |session, cx| {
                        if playing {
                            session.set_paused(!paused, cx);
                        } else {
                            session.play(cx);
                        }
                    });
                })
                .when(!connected, |this| this.opacity(0.4))
            })
            .when(playing, |this| {
                let session = session.clone();
                this.child(ui::tool_button("stop", tr("■ Stop"), false, move |_, _, cx| {
                    session.update(cx, |session, cx| session.stop(cx));
                }))
            })
            .child(div().w(px(8.)))
            .child(mode_button("gizmo-move", "Move (W)", GizmoMode::Translate))
            .child(mode_button("gizmo-rotate", "Rotate (E)", GizmoMode::Rotate))
            .child(mode_button("gizmo-scale", "Scale (R)", GizmoMode::Scale))
            .child(div().w(px(8.)))
            .child(snap_control("snap-move", "⊞", snap.translate, &TRANSLATE_STEPS, " m", |snap, value| snap.translate = value))
            .child(snap_control("snap-rotate", "∠", snap.rotate, &ROTATE_STEPS, "°", |snap, value| snap.rotate = value))
            .child(snap_control("snap-scale", "⤢", snap.scale, &SCALE_STEPS, "", |snap, value| snap.scale = value))
            .child(div().w(px(8.)))
            .child(view_button("view-lit", "Lit", ViewMode::Lit))
            .child(view_button("view-unlit", "Unlit", ViewMode::Unlit))
            .child(view_button("view-wireframe", "Wireframe", ViewMode::Wireframe))
            .child(visualize_menu(session.clone(), view_mode, &view_modes))
            .child(div().flex_1())
            .children(stats.map(|stats| div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(stats)))
            .when(playing, |this| {
                this.child(
                    div()
                        .px_2()
                        .rounded(px(3.))
                        .bg(rgb(PLAYING_COLOR))
                        .text_xs()
                        .text_color(rgb(0x111111))
                        .child(tr("PLAYING")),
                )
            })
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(if problem {
                        ui::ERROR
                    } else if connected {
                        ui::OK
                    } else {
                        ui::WARN
                    }))
                    .child(status),
            )
            .child({
                let session = session.clone();
                ui::tool_button("restart", tr("Restart Game"), false, move |_, _, cx| {
                    session.update(cx, |session, cx| session.restart(cx));
                })
            })
    }
}

/// Passi dello snap, come i menu di Unreal (metri, gradi, scala).
const TRANSLATE_STEPS: [f32; 7] = [0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 5.0];
const ROTATE_STEPS: [f32; 7] = [1.0, 5.0, 10.0, 15.0, 30.0, 45.0, 90.0];
const SCALE_STEPS: [f32; 5] = [0.0625, 0.125, 0.25, 0.5, 1.0];
/// Colore del bordo del viewport durante il Play-In-Editor.
const PLAYING_COLOR: u32 = 0x7fc84a;
/// Spessore del bordo: la finestra del gioco si rimpicciolisce di tanto per
/// lasciarlo vedere.
const PLAYING_BORDER: f32 = 3.;

fn trim_number(value: f32) -> String {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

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
        let connected = session.read(cx).state.is_connected();
        let window_id = window.window_handle().window_id();
        let blocked = Workspace::overlay_blocks_viewport(window_id, cx);
        let dragging_asset = content_browser::asset_drag_active(cx);
        let placeholder: SharedString = if !connected {
            session.read(cx).state.label()
        } else if dragging_asset {
            tr("Drop the asset here to place it in the level")
        } else if blocked {
            tr("Viewport paused while the editor shows something on top")
        } else {
            "".into()
        };
        let viewport = session.read(cx).viewport.clone();
        let active = self.active;
        let game_bounds = self.game_bounds.clone();
        let drop_bounds = self.game_bounds.clone();
        let playing = session.read(cx).playing;

        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::DARK_BG))
            .text_color(rgb(ui::TEXT))
            .child(self.toolbar(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    // Durante il Play il viewport ha un bordo colorato, come in Unreal.
                    .when(playing, |this| this.bg(rgb(PLAYING_COLOR)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(ui::TEXT_DIM))
                    .text_sm()
                    .child(placeholder)
                    // Un asset del Content Browser rilasciato qui entra nella scena
                    // nel punto sotto il cursore.
                    .drag_over::<DraggedAsset>(|style, _, _, _| style.border_2().border_color(rgb(ui::ACCENT)))
                    .on_drop(move |asset: &DraggedAsset, window, cx| {
                        let point = drop_bounds.get().map(|bounds| {
                            let mouse = window.mouse_position();
                            let x = f32::from(mouse.x - bounds.origin.x) / f32::from(bounds.size.width).max(1.);
                            let y = f32::from(mouse.y - bounds.origin.y) / f32::from(bounds.size.height).max(1.);
                            [x.clamp(0., 1.), y.clamp(0., 1.)]
                        });
                        let path = asset.path.clone();
                        // I glTF diventano istanze, i suoni Audio Emitter.
                        let placeable = matches!(asset.kind, oxide_project::AssetKind::Gltf | oxide_project::AssetKind::Audio);
                        Session::global(cx).update(cx, |session, cx| {
                            if placeable {
                                session.spawn_asset(path, point, None, cx);
                            } else {
                                session.log.editor(
                                    crate::log::Level::Warn,
                                    crate::i18n::trf("{path}: only glTF scenes and sounds can be placed in the level", &[("path", &path)]),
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
                                // Lo stato va ricalcolato a ogni disegno: il
                                // pannello può essere appena passato in un'altra
                                // finestra, o un trascinamento può essere appena finito.
                                let visible = active
                                    && connected
                                    && !cx.has_active_drag()
                                    && !Workspace::overlay_blocks_viewport(window_id, cx);
                                game_bounds.set(Some(bounds));
                                let mut bounds = bounds;
                                if playing {
                                    let inset = px(PLAYING_BORDER);
                                    bounds.origin.x += inset;
                                    bounds.origin.y += inset;
                                    bounds.size.width = (bounds.size.width - inset * 2.).max(px(1.));
                                    bounds.size.height = (bounds.size.height - inset * 2.).max(px(1.));
                                }
                                // Il cassetto dell'Output Log scorre sopra il viewport, come
                                // in Unreal: il gioco tiene la sua dimensione e viene solo
                                // ritagliato dove c'è il cassetto.
                                let clip = crate::workspace::OutputDrawer::cover_top(window, cx).filter(|top| *top < bounds.bottom());
                                viewport.update(hwnd, bounds, window.scale_factor(), visible, clip);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    ),
            )
    }
}

/// Il menu "Visualize": i visualizer del renderer (Patina, Facet) dichiarati dal
/// gioco con `oxide.view.modes`, raggruppati per sottosistema.
fn visualize_menu(
    session: gpui::Entity<Session>,
    view_mode: ViewMode,
    modes: &[oxide_protocol::visualization::VisualizationInfo],
) -> impl IntoElement {
    use gpui_component::button::Button;
    use gpui_component::menu::{DropdownMenu, PopupMenuItem};
    use gpui_component::{Disableable, Selectable, Sizable};

    let label = match view_mode {
        ViewMode::Visualize(id) => modes
            .iter()
            .find(|info| info.id == id)
            .map(|info| SharedString::from(format!("{} ▾", info.label)))
            .unwrap_or_else(|| tr("Visualize ▾")),
        _ => tr("Visualize ▾"),
    };
    let modes = modes.to_vec();
    Button::new("view-visualize")
        .label(label)
        .xsmall()
        .selected(matches!(view_mode, ViewMode::Visualize(_)))
        .disabled(modes.is_empty())
        .dropdown_menu(move |mut menu, window, cx| {
            // Il menu scende sopra la finestra di gioco: va nascosta finché è aperto.
            Workspace::note_popup_opened(window, cx);
            let current = session.read(cx).view_mode;
            let mut group: Option<&str> = None;
            for info in &modes {
                if group != Some(info.group.as_str()) {
                    if group.is_some() {
                        menu = menu.separator();
                    }
                    menu = menu.label(info.group.clone());
                    group = Some(info.group.as_str());
                }
                let mode = ViewMode::Visualize(info.id);
                let session = session.clone();
                menu = menu.item(
                    PopupMenuItem::new(info.label.clone())
                        .checked(current == mode)
                        .on_click(move |_, _, cx| session.update(cx, |session, cx| session.set_view_mode(mode, cx))),
                );
            }
            menu
        })
}
