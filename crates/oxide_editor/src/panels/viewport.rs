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
use gpui::{Context, FocusHandle, SharedString, Window, canvas, div, prelude::*, px, rgb};
use gpui_component::dock::{BasePanel, TabGroup};
use oxide_protocol::GizmoMode;

pub struct ViewportPanel {
    focus: FocusHandle,
    active: bool,
}

impl ViewportPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            active: true,
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Session::global(cx);
        let state = session.read(cx);
        let paused = state.paused;
        let connected = state.state.is_connected();
        let mode = state.gizmo_mode;
        let status: SharedString = state.state.label();
        let problem = state.state.is_problem();

        let mode_button = |id: &'static str, label: &'static str, button_mode: GizmoMode| {
            let session = session.clone();
            ui::tool_button(id, tr(label), mode == button_mode, move |_, _, cx| {
                session.update(cx, |session, cx| session.set_gizmo_mode(button_mode, cx));
            })
        };

        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child({
                let session = session.clone();
                ui::tool_button("play", if paused { tr("▶ Play") } else { tr("⏸ Pause") }, !paused, move |_, _, cx| {
                    session.update(cx, |session, cx| session.set_paused(!paused, cx));
                })
            })
            .child(div().w(px(8.)))
            .child(mode_button("gizmo-move", "Move (W)", GizmoMode::Translate))
            .child(mode_button("gizmo-rotate", "Rotate (E)", GizmoMode::Rotate))
            .child(mode_button("gizmo-scale", "Scale (R)", GizmoMode::Scale))
            .child(div().flex_1())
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
        let placeholder: SharedString = if !connected {
            session.read(cx).state.label()
        } else if blocked {
            tr("Viewport paused while the editor shows something on top")
        } else {
            "".into()
        };
        let viewport = session.read(cx).viewport.clone();
        let active = self.active;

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
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(ui::TEXT_DIM))
                    .text_sm()
                    .child(placeholder)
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
                                // Il cassetto dell'Output Log copre il fondo della finestra:
                                // il gioco si restringe alla parte che resta scoperta, così
                                // si vede sia il viewport sia il cassetto.
                                let mut bounds = bounds;
                                let mut visible = visible;
                                if let Some(top) = crate::workspace::OutputDrawer::cover_top(window, cx)
                                    && top < bounds.bottom()
                                {
                                    bounds.size.height = (top - bounds.origin.y).max(px(0.));
                                    visible &= bounds.size.height > px(16.);
                                }
                                viewport.update(hwnd, bounds, window.scale_factor(), visible);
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
