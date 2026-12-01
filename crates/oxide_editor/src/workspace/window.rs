//! Il contenuto di ogni finestra dell'editor: il dock e, nella finestra
//! principale, la barra dei menu e quella di stato.

use super::{Workspace, titlebar};
use crate::actions;
use crate::i18n::{tr, trf};
use crate::panels::PanelKind;
use crate::session::Session;
use crate::ui;
use gpui::{
    AnyElement, App, Context, DispatchPhase, Entity, MouseDownEvent, MouseUpEvent, SharedString, Subscription, Window,
    anchored, canvas, deferred, div, prelude::*, px, rgb,
};
use gpui_component::dock::{DockArea, DockEvent, DragPanel};
use std::rc::Rc;

type MenuAction = Rc<dyn Fn(&mut Window, &mut App)>;

enum MenuEntry {
    Item {
        label: SharedString,
        shortcut: Option<&'static str>,
        checked: bool,
        enabled: bool,
        action: MenuAction,
    },
    Separator,
}

pub struct EditorWindow {
    area: Entity<DockArea>,
    main: bool,
    open_menu: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl EditorWindow {
    pub fn new(area: Entity<DockArea>, main: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let window_id = window.window_handle().window_id();
        let mut subscriptions = vec![
            cx.subscribe(&area, move |_, _, event: &DockEvent, cx| {
                if matches!(event, DockEvent::LayoutChanged) {
                    // Una finestra flottante rimasta vuota (ultima scheda chiusa) si chiude.
                    let workspace = Workspace::global(cx);
                    cx.defer(move |cx| workspace.update(cx, |this, cx| this.close_if_empty(window_id, cx)));
                }
            }),
            cx.observe_window_bounds(window, move |_, window, cx| {
                let bounds = window.window_bounds();
                Workspace::global(cx).update(cx, |this, cx| {
                    if this.report_bounds(window_id, bounds) {
                        this.on_window_moved(window_id, cx);
                    }
                });
            }),
        ];
        if main {
            subscriptions.push(cx.observe(&Session::global(cx), |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&Workspace::global(cx), |_, _, cx| cx.notify()));
        }
        window.on_window_should_close(cx, move |window, cx| {
            let workspace = Workspace::global(cx);
            if main {
                // Chiudere la finestra principale chiude l'editor (e il gioco).
                workspace.update(cx, |this, cx| this.save_now(cx));
                cx.defer(|cx| cx.quit());
                true
            } else {
                // Se il gioco è ancora dentro questa finestra la chiusura
                // aspetta che se ne vada (vedi `Workspace::retire`).
                workspace.update(cx, |this, cx| this.floating_closed_by_user(window_id, window, cx))
            }
        });
        Self {
            area,
            main,
            open_menu: None,
            _subscriptions: subscriptions,
        }
    }

    fn menus(&self, cx: &App) -> Vec<(SharedString, Vec<MenuEntry>)> {
        let session = Session::global(cx);
        let state = session.read(cx);
        let workspace = Workspace::global(cx);
        let item = |label: &'static str, shortcut: Option<&'static str>, enabled: bool, action: MenuAction| MenuEntry::Item {
            label: tr(label),
            shortcut,
            checked: false,
            enabled,
            action,
        };
        let dispatch = |action: Box<dyn gpui::Action>| -> MenuAction {
            Rc::new(move |window: &mut Window, cx: &mut App| window.dispatch_action(action.boxed_clone(), cx))
        };

        let file = vec![
            item("Open Scene…", Some("Ctrl+O"), true, dispatch(Box::new(actions::OpenScene))),
            item("Save Scene", Some("Ctrl+S"), true, dispatch(Box::new(actions::SaveScene))),
            item("Save Scene As…", None, true, dispatch(Box::new(actions::SaveSceneAs))),
            MenuEntry::Separator,
            item("Exit", None, true, dispatch(Box::new(actions::Quit))),
        ];
        let edit = vec![
            item("Undo", Some("Ctrl+Z"), state.undo.can_undo(), dispatch(Box::new(actions::Undo))),
            item("Redo", Some("Ctrl+Y"), state.undo.can_redo(), dispatch(Box::new(actions::Redo))),
            MenuEntry::Separator,
            item("Editor Preferences…", None, true, dispatch(Box::new(actions::OpenPreferences))),
        ];
        let mut windows: Vec<MenuEntry> = PanelKind::ALL
            .into_iter()
            .map(|kind| {
                let workspace = workspace.clone();
                MenuEntry::Item {
                    label: kind.title().into(),
                    shortcut: None,
                    checked: workspace.read(cx).locate(kind, cx).is_some(),
                    enabled: true,
                    action: Rc::new(move |_, cx| workspace.update(cx, |this, cx| this.show_panel(kind, cx))),
                }
            })
            .collect();
        windows.push(MenuEntry::Separator);
        windows.push(item("Reset Layout", None, true, dispatch(Box::new(actions::ResetLayout))));
        let game = vec![
            item(if state.paused { "Play" } else { "Pause" }, Some("Alt+P"), state.state.is_connected(), dispatch(Box::new(actions::TogglePlay))),
            item("Restart Game", None, true, dispatch(Box::new(actions::RestartGame))),
        ];
        vec![(tr("File"), file), (tr("Edit"), edit), (tr("Window"), windows), (tr("Game"), game)]
    }

    fn set_menu(&mut self, menu: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.open_menu.is_some();
        self.open_menu = menu;
        let id = window.window_handle().window_id();
        match (was_open, menu.is_some()) {
            (false, true) => Workspace::note_popup_opened(window, cx),
            (true, false) => Workspace::global(cx).update(cx, |this, cx| this.popup_closed(id, cx)),
            _ => {}
        }
        cx.notify();
    }

    fn render_menu_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let menus = self.menus(cx);
        let mut bar = div().flex().items_center().h_full().text_sm();
        for (index, (title, entries)) in menus.into_iter().enumerate() {
            let open = self.open_menu == Some(index);
            let mut button = div()
                .id(("menu", index))
                .relative()
                .px_3()
                .py(px(4.))
                .rounded(px(3.))
                .cursor_pointer()
                .text_color(rgb(0xc8c8c8))
                .when(open, |this| this.bg(rgb(0x3a3a3a)))
                .hover(|this| this.bg(rgb(0x333333)))
                .child(title)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let next = if this.open_menu == Some(index) { None } else { Some(index) };
                    this.set_menu(next, window, cx);
                }))
                // Con un menu già aperto, passare sopra un altro titolo lo apre.
                .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    if *hovered && this.open_menu.is_some() && this.open_menu != Some(index) {
                        this.set_menu(Some(index), window, cx);
                    }
                }));
            if open {
                button = button.child(
                    div().absolute().top(px(26.)).left_0().child(deferred(
                        anchored().child(self.render_menu_list(entries, cx)),
                    )),
                );
            }
            bar = bar.child(button);
        }
        bar
    }

    fn render_menu_list(&mut self, entries: Vec<MenuEntry>, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div()
            .id("menu-list")
            .occlude()
            .min_w(px(220.))
            .py_1()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(4.))
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.set_menu(None, window, cx)));
        for (index, entry) in entries.into_iter().enumerate() {
            list = list.child(match entry {
                MenuEntry::Separator => div().my_1().h(px(1.)).bg(rgb(0x3a3a3a)).into_any_element(),
                MenuEntry::Item {
                    label,
                    shortcut,
                    checked,
                    enabled,
                    action,
                } => div()
                    .id(("menu-item", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(4.))
                    .when(enabled, |this| this.cursor_pointer().hover(|this| this.bg(rgb(ui::SELECTED))))
                    .when(!enabled, |this| this.text_color(rgb(0x666666)))
                    .child(div().w(px(12.)).child(if checked { "✓" } else { "" }))
                    .child(div().flex_1().child(label))
                    .children(shortcut.map(|shortcut| div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(shortcut)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !enabled {
                            return;
                        }
                        this.set_menu(None, window, cx);
                        action(window, cx);
                    }))
                    .into_any_element(),
            });
        }
        list.into_any_element()
    }

    /// La testata della finestra principale, come in Unreal: logo a sinistra,
    /// menu sulla prima riga, scheda della scena sulla seconda, pulsanti della
    /// finestra in alto a destra. Tutto lo spazio vuoto trascina la finestra.
    fn render_header(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Session::global(cx);
        let state = session.read(cx);
        let scene = state
            .scene_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().trim_end_matches(".scn.ron").to_owned())
            .unwrap_or_else(|| tr("Untitled").to_string());
        let game = state.state.label();
        div()
            .flex()
            .flex_shrink_0()
            .bg(rgb(0x151515))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(titlebar::logo())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(titlebar::ROW_HEIGHT))
                            .child(self.render_menu_bar(cx))
                            .child(titlebar::drag_area("header-drag-top"))
                            .child(titlebar::window_controls(window)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .h(px(titlebar::ROW_HEIGHT))
                            .child(titlebar::document_tab(scene))
                            .child(titlebar::drag_area("header-drag-bottom"))
                            .child(div().px_3().text_xs().text_color(rgb(ui::TEXT_DIM)).child(game)),
                    ),
            )
    }

    /// La testata di una finestra flottante: solo trascinamento e pulsanti.
    fn render_floating_header(&self, window: &Window) -> impl IntoElement {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(titlebar::ROW_HEIGHT))
            .bg(rgb(0x151515))
            .child(div().pl_3().text_xs().text_color(rgb(ui::TEXT_DIM)).window_control_area(gpui::WindowControlArea::Drag).child("Oxide Editor"))
            .child(titlebar::drag_area("floating-drag"))
            .child(titlebar::window_controls(window))
    }

    fn render_status_bar(&self, cx: &App) -> impl IntoElement {
        let session = Session::global(cx);
        let state = session.read(cx);
        let color = if state.state.is_problem() {
            ui::ERROR
        } else if state.state.is_connected() {
            ui::OK
        } else {
            ui::WARN
        };
        let selection = state
            .selected
            .map(|id| trf("Selected: {name}", &[("name", &state.display_name(id))]))
            .unwrap_or_else(|| tr("Nothing selected").to_string());
        let scene = state
            .scene_path
            .as_ref()
            .map(|path| trf("Scene: {path}", &[("path", &path.display())]))
            .unwrap_or_else(|| tr("Scene not saved").to_string());
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(22.))
            .px_2()
            .bg(rgb(0x1c1c1c))
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .child(div().size(px(8.)).rounded_full().bg(rgb(color)))
            .child(state.state.label())
            .child(div().text_color(rgb(ui::TEXT)).child(selection))
            .child(div().flex_1())
            .child(scene)
            .child(if state.paused { tr("Simulation paused") } else { tr("Simulation running") })
    }
}

impl Render for EditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_id = window.window_handle().window_id();
        // La dimensione del font delle preferenze scala tutto il testo.
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let workspace = Workspace::global(cx);
        let hover = workspace.read(cx).hover_for(window_id);

        // Ascoltatori in fase di cattura: vedono il rilascio del mouse prima
        // che GPUI chiuda il trascinamento, e i click che chiudono i popup.
        let listeners = canvas(
            |_, _, _| {},
            {
                let workspace = workspace.clone();
                move |_, _, window, _| {
                    let up = workspace.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            up.update(cx, |this, cx| this.on_mouse_up(window_id, cx));
                        }
                    });
                    let down = workspace.clone();
                    window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            down.update(cx, |this, cx| this.on_mouse_down(window_id, cx));
                        }
                    });
                }
            },
        )
        .absolute()
        .size_0();

        div()
            .id("editor-window")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x121212))
            .text_color(rgb(ui::TEXT))
            .key_context("OxideEditor")
            .on_drag_move::<DragPanel>({
                let workspace = workspace.clone();
                move |event, _, cx| workspace.update(cx, |this, cx| this.on_tab_drag_move(window_id, event, cx))
            })
            .child(listeners)
            .font_family(crate::settings::UI_FONT)
            .when(self.main, |this| this.child(self.render_header(window, cx)))
            .when(!self.main, |this| this.child(self.render_floating_header(window)))
            .child(div().flex_1().min_h(px(0.)).child(self.area.clone()))
            .when(self.main, |this| this.child(self.render_status_bar(cx)))
            .when_some(hover, |this, hover| {
                this.child(
                    div()
                        .absolute()
                        .left(hover.rect.origin.x)
                        .top(hover.rect.origin.y)
                        .w(hover.rect.size.width)
                        .h(hover.rect.size.height)
                        .bg(ui::with_alpha(ui::ACCENT, 0.25))
                        .border_2()
                        .border_color(rgb(ui::ACCENT)),
                )
            })
    }
}
