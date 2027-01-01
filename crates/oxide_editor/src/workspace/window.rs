//! The content of every editor window: the dock and, in the main
//! window, the menu bar and the status bar.

use super::drawer::{self, OutputDrawer};
use super::{Workspace, titlebar};
use crate::actions;
use crate::i18n::{tr, trf};
use crate::panels::PanelKind;
use crate::session::Session;
use crate::ui;
use gpui::{
    AnyElement, App, Context, DispatchPhase, Entity, MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Subscription, Window,
    anchored, canvas, deferred, div, prelude::*, px, rgb,
};
use super::documents::{DocumentId, DocumentKind};
use gpui_component::dock::{DockArea, DockEvent, DragPanel};
use gpui_component::scroll::ScrollableElement as _;
use std::rc::Rc;

type MenuAction = Rc<dyn Fn(&mut Window, &mut App)>;

enum MenuEntry {
    Item {
        label: SharedString,
        /// Icon from `icons.rs`, to the left of the label.
        icon: Option<&'static str>,
        /// Its colour (the family colour of what it adds); grey without it.
        icon_color: Option<u32>,
        shortcut: Option<SharedString>,
        /// What the command does, shown on hover.
        tooltip: Option<SharedString>,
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
    /// The window fills the screen (Window > Fullscreen, F11).
    fullscreen: bool,
    /// The scroll of the documents bar and the document it brought
    /// into view the last time (`None` = the scene).
    document_scroll: gpui::ScrollHandle,
    document_shown: std::cell::Cell<Option<Option<DocumentId>>>,
    /// Has the keyboard when no panel has it, while the window shows the level (see `level_focus`).
    focus: gpui::FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EditorWindow {
    pub fn new(area: Entity<DockArea>, main: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let window_id = window.window_handle().window_id();
        let mut subscriptions = vec![
            cx.subscribe(&area, move |_, _, event: &DockEvent, cx| {
                if matches!(event, DockEvent::LayoutChanged) {
                    // A floating window left empty (last tab closed) is closed.
                    let workspace = Workspace::global(cx);
                    cx.defer(move |cx| workspace.update(cx, |this, cx| this.close_if_empty(window_id, cx)));
                }
            }),
            cx.observe_window_bounds(window, move |_, window, cx| {
                let bounds = window.window_bounds();
                Workspace::global(cx).update(cx, |this, _| this.report_bounds(window_id, bounds));
            }),
        ];
        subscriptions.push(cx.observe(&crate::asset_picker::AssetPicker::global(cx), |_, _, cx| cx.notify()));
        // What had the keyboard is gone, like a field closed with Enter: its panel takes it back. If
        // the panel is gone too, the level: with no focus at all a shortcut would reach nobody.
        subscriptions.push(cx.on_focus_lost(window, move |_, window, cx| {
            let panel = window.focus_lost_restore_target(cx).or_else(|| Workspace::global(cx).read(cx).level_focus.get(&window_id).cloned());
            if let Some(panel) = panel {
                window.focus(&panel, cx);
            }
        }));
        if main {
            subscriptions.push(cx.observe(&Session::global(cx), |_, _, cx| cx.notify()));
            // The viewport's commands are drawn in this window's bar.
            if let Some(viewport) = cx.try_global::<crate::panels::Panels>().map(|panels| panels.viewport.clone()) {
                subscriptions.push(cx.observe(&viewport, |_, _, cx| cx.notify()));
            }
            subscriptions.push(cx.observe(&Workspace::global(cx), |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&OutputDrawer::global(cx), |_, _, cx| cx.notify()));
            let toasts = crate::toasts::Toasts::global(cx);
            subscriptions.push(cx.observe(&toasts, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&crate::git::ProjectGit::global(cx), |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe(&super::CommandPaletteState::global(cx), move |this, _, cx| {
                // The palette takes the place of the menu.
                if super::CommandPaletteState::is_open(cx) {
                    this.open_menu = None;
                }
                cx.notify();
            }));
            // Esc closes the open menu, before reaching the active panel.
            let view = cx.entity().downgrade();
            subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key != "escape" || window.window_handle().window_id() != window_id {
                    return;
                }
                let closed = view.update(cx, |this, cx| {
                    let open = this.open_menu.is_some();
                    if open {
                        this.set_menu(None, cx);
                    }
                    open
                });
                if closed.unwrap_or(false) {
                    cx.stop_propagation();
                }
            }));
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        window.on_window_should_close(cx, move |window, cx| {
            let workspace = Workspace::global(cx);
            if main {
                // Closing the main window closes the editor (and the game),
                // first asking about documents with unsaved changes.
                workspace.update(cx, |this, cx| this.request_quit(cx));
                false
            } else {
                // If the game is still inside this window the close
                // waits for it to leave (see `Workspace::retire`).
                workspace.update(cx, |this, cx| this.floating_closed_by_user(window_id, window, cx))
            }
        });
        Self {
            area,
            main,
            open_menu: None,
            fullscreen: false,
            document_scroll: gpui::ScrollHandle::new(),
            document_shown: std::cell::Cell::new(None),
            focus,
            _subscriptions: subscriptions,
        }
    }

    fn menus(&self, cx: &App) -> Vec<(SharedString, Vec<MenuEntry>)> {
        let session = Session::global(cx);
        let state = session.read(cx);
        let workspace = Workspace::global(cx);
        let has_selection = !state.selection.is_empty();
        let connected = state.state.is_connected();
        // An entry that runs a registry command: the name and the shortcut
        // in force (even if customized) come from there.
        let command = |id: &'static str, enabled: bool| {
            let def = actions::find(id).expect("registered command");
            MenuEntry::Item {
                label: tr(def.label),
                icon: command_icon(id),
                icon_color: command_icon_color(id),
                shortcut: actions::keystroke_for(def, cx).map(|key| display_keystroke(&key).into()),
                tooltip: command_tooltip(id).map(|text| tr(text)),
                checked: false,
                enabled,
                action: Rc::new(move |_: &mut Window, cx: &mut App| {
                    actions::run(id, cx);
                }),
            }
        };

        let has_project = crate::project::ProjectState::global(cx).read(cx).current.is_some();
        let file = vec![
            command("file.open_project", true),
            command("file.import_assets", has_project),
            command("file.package_project", has_project),
            command("tools.install_blender_addon", true),
            MenuEntry::Separator,
            command("file.new_scene", connected),
            command("file.open_scene", connected),
            command("file.save_scene", connected),
            command("file.save_scene_as", connected),
            MenuEntry::Separator,
            command("file.exit", true),
        ];
        let edit = vec![
            command("edit.undo", state.undo.can_undo()),
            command("edit.redo", state.undo.can_redo()),
            MenuEntry::Separator,
            command("edit.copy", has_selection),
            command("edit.paste", state.clipboard.is_some()),
            command("edit.duplicate", has_selection),
            command("edit.delete", has_selection),
            command("edit.rename", state.selected.is_some()),
            command("edit.browse", has_selection),
            command("edit.edit_asset", has_selection),
            command("edit.references", true),
            MenuEntry::Separator,
            command("edit.select_all", connected),
            command("edit.select_none", has_selection),
            command("viewport.frame", has_selection && !state.playing),
            command("viewport.look_through", !state.playing && (state.look_through.is_some() || state.selected_camera().is_some())),
            MenuEntry::Separator,
            command("edit.preferences", true),
            command("edit.addons", true),
            command("edit.project_settings", true),
        ];
        let mut add: Vec<MenuEntry> = [
            "add.empty",
            "",
            "add.third_person_player",
            "add.first_person_player",
            "add.player_start",
            "",
            "add.cube",
            "add.sphere",
            "add.plane",
            "add.cylinder",
            "add.capsule",
            "",
            "add.physics_cube",
            "add.physics_sphere",
            "",
            "add.terrain",
            "",
            "add.directional_light",
            "add.point_light",
            "add.spot_light",
            "",
            "add.camera",
            "add.camera_rail",
            "",
            "add.sky",
            "add.render_settings",
            "add.zone_sphere",
            "add.zone_region",
            "add.fog_volume",
            "add.reflection_probe",
            "add.decal",
            "add.ground_decal",
            "add.landscape_path",
            "",
            "add.ocean",
            "add.lake",
            "add.river",
            "add.flow_domain",
            "add.flow_source",
            "add.flow_drain",
            "",
            "add.audio_emitter",
            "add.particle_effect",
            "add.gaussian_splat",
            "add.ui_root",
            "",
            "add.fixture",
            "add.projector",
            "add.screen",
            "add.laser",
            "add.laser_zone",
        ]
        .into_iter()
        .map(|id| if id.is_empty() { MenuEntry::Separator } else { command(id, connected && !state.playing) })
        .collect();
        add.extend(actor_entries(&state.actors, connected && !state.playing));
        let mut windows: Vec<MenuEntry> = PanelKind::OWN
            .into_iter()
            .chain(PanelKind::of_addons(true))
            .map(|kind| {
                let workspace = workspace.clone();
                MenuEntry::Item {
                    label: tr(kind.title()),
                    icon: Some(kind.icon()),
                    icon_color: None,
                    shortcut: None,
                    tooltip: None,
                    checked: workspace.read(cx).locate(kind, cx).is_some(),
                    enabled: true,
                    action: Rc::new(move |_, cx| workspace.update(cx, |this, cx| this.show_panel(kind, cx))),
                }
            })
            .collect();
        windows.push(MenuEntry::Separator);
        windows.push(command("window.command_palette", true));
        windows.push(command("window.reset_layout", true));
        windows.push(MenuEntry::Separator);
        let mut fullscreen = command("window.fullscreen", true);
        if let MenuEntry::Item { checked, .. } = &mut fullscreen {
            *checked = self.fullscreen;
        }
        windows.push(fullscreen);
        let mut game = vec![command("play.toggle", connected)];
        if let Some(MenuEntry::Item { label, .. }) = game.first_mut() {
            *label = match (state.playing, state.paused) {
                (false, _) => tr("Play"),
                (true, true) => tr("Resume"),
                (true, false) => tr("Pause"),
            };
        }
        game.push(command("play.simulate", connected && !state.playing));
        game.push(command("play.stop", state.playing));
        game.push(command("play.eject", state.playing));
        if let Some(MenuEntry::Item { label, .. }) = game.last_mut() {
            *label = if state.ejected { tr("Possess") } else { tr("Eject") };
        }
        game.push(command("play.release_mouse", state.playing && !state.ejected));
        game.push(MenuEntry::Separator);
        game.push(command("live.laser_stop", connected));
        game.push(command("live.show", connected));
        if state.showing()
            && let Some(MenuEntry::Item { label, .. }) = game.last_mut()
        {
            *label = tr("End Show");
        }
        game.push(command("live.show_launch", connected));
        game.push(MenuEntry::Separator);
        game.push(command("game.restart", !state.is_building()));
        game.push(command("game.reload", !state.playing));
        let help = vec![
            command("help.shortcuts", true),
            MenuEntry::Separator,
            command("help.project_readme", crate::readme::file(cx).is_some()),
            command("help.open_logs_folder", crate::log_files::folder(cx).is_some()),
            MenuEntry::Separator,
            command("help.changelog", true),
            command("help.check_updates", true),
            command("help.about", true),
        ];
        // What the add-ons do, if there is any: without, there is no such menu.
        let tools: Vec<MenuEntry> = actions::addon_commands()
            .into_iter()
            .filter(|def| def.addon().is_some_and(|act| act.menus.contains(&"tools")))
            .map(|def| {
                let mut entry = command(def.id, true);
                if let (MenuEntry::Item { icon, tooltip, .. }, Some(act)) = (&mut entry, def.addon()) {
                    *icon = Some(act.icon);
                    *tooltip = (!act.tooltip.is_empty()).then(|| act.tooltip.into());
                }
                entry
            })
            .collect();
        let mut menus = vec![(tr("File"), file), (tr("Edit"), edit), (tr("Add"), add), (tr("Window"), windows), (tr("Build"), game)];
        if !tools.is_empty() {
            menus.push((tr("Tools"), tools));
        }
        menus.push((tr("Help"), help));
        menus
    }

    fn set_menu(&mut self, menu: Option<usize>, cx: &mut Context<Self>) {
        self.open_menu = menu;
        cx.notify();
    }

    /// `max_height`: how tall an open menu can be before it scrolls (the Add
    /// menu does not fit on a laptop screen).
    fn render_menu_bar(&mut self, max_height: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    let next = if this.open_menu == Some(index) { None } else { Some(index) };
                    this.set_menu(next, cx);
                }))
                // With a menu already open, hovering another title opens it.
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.open_menu.is_some() && this.open_menu != Some(index) {
                        this.set_menu(Some(index), cx);
                    }
                }));
            if open {
                button = button.child(
                    div().absolute().top(px(26.)).left_0().child(deferred(
                        anchored().child(self.render_menu_list(entries, max_height, cx)),
                    )),
                );
            }
            bar = bar.child(button);
        }
        bar
    }

    fn render_menu_list(&mut self, entries: Vec<MenuEntry>, max_height: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let frame = div()
            .id("menu-list")
            .relative()
            .occlude()
            .min_w(px(220.))
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(4.))
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.set_menu(None, cx)));
        let mut list = div().id("menu-items").flex().flex_col().py_1();
        for (index, entry) in entries.into_iter().enumerate() {
            list = list.child(match entry {
                MenuEntry::Separator => div().my_1().h(px(1.)).bg(rgb(0x3a3a3a)).into_any_element(),
                MenuEntry::Item {
                    label,
                    icon,
                    icon_color,
                    shortcut,
                    tooltip,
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
                    .child(div().w(px(16.)).flex().items_center().children(icon.map(|icon| {
                        // A disabled entry keeps its colour, faded.
                        div().when(!enabled, |this| this.opacity(0.4)).child(crate::icons::icon(icon, icon_color.unwrap_or(0xb8b8b8), 14.))
                    })))
                    .child(div().flex_1().child(label))
                    .children(shortcut.map(|shortcut| div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(shortcut)))
                    .when_some(tooltip, |this, tooltip| this.tooltip(ui::tooltip(tooltip)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !enabled {
                            return;
                        }
                        this.set_menu(None, cx);
                        action(window, cx);
                    }))
                    .into_any_element(),
            });
        }
        frame.child(list.max_h(max_height).overflow_y_scrollbar()).into_any_element()
    }

    /// The header of the main window: logo on the left,
    /// menu on the first row, scene tab on the second, window buttons
    /// at the top right. All the empty space drags the window.
    fn render_header(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Session::global(cx);
        let state = session.read(cx);
        let scene = state
            .scene_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().trim_end_matches(".scn.ron").to_owned())
            .unwrap_or_else(|| tr("Untitled").to_string());
        // The project in front of the scene, like "Project - Level" in another engine;
        // the name can also be read at the top right.
        let project = crate::project::ProjectState::global(cx).read(cx).current.as_ref().map(|open| (open.project.name().to_owned(), open.project.root.clone()));
        let scene = match &project {
            Some((name, _)) => format!("{name} — {scene}"),
            None => scene,
        };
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
                            .child(self.render_menu_bar(window.viewport_size().height - px(MENU_MARGIN), cx))
                            .child(titlebar::drag_area("header-drag-top"))
                            .children(project.as_ref().map(|(name, root)| titlebar::project_tab(name, root)))
                            .child(titlebar::window_controls(window)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .h(px(titlebar::ROW_HEIGHT))
                            .child(self.render_document_bar(scene, f32::from(window.viewport_size().width), cx))
                            // There is always a stretch left to drag the window by.
                            .child(titlebar::drag_area("header-drag-bottom").min_w(px(DOCUMENT_BAR_DRAG))),
                    ),
            )
    }

    /// The header of a floating window: only dragging and buttons.
    /// For a detached document: its title and the button to re-dock it.
    fn render_floating_header(&self, window: &Window, cx: &App) -> impl IntoElement {
        let window_id = window.window_handle().window_id();
        let workspace = Workspace::global(cx);
        let document = workspace
            .read(cx)
            .document_of_window(window_id)
            .and_then(|id| workspace.read(cx).document(id).map(|doc| (id, doc.title(), doc.kind.clone())));
        let title: SharedString = match &document {
            Some((_, title, _)) => title.clone(),
            None => "Oxide Editor".into(),
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .h(px(titlebar::ROW_HEIGHT))
            .bg(rgb(0x151515))
            .when_some(document.as_ref().map(|(_, _, kind)| document_icon(kind, cx)), |this, icon| this.child(div().pl_3().child(icon.0)))
            .child(div().pl_3().text_xs().text_color(rgb(ui::TEXT_DIM)).window_control_area(gpui::WindowControlArea::Drag).child(title))
            .when_some(document.map(|(id, _, _)| id), |this, id| {
                this.child(ui::tool_button("document-attach", tr("⇱ Attach to Editor"), false, move |_, _, cx| {
                    let workspace = Workspace::global(cx);
                    cx.defer(move |cx| workspace.update(cx, |this, cx| this.attach_document(id, cx)));
                }))
            })
            .child(titlebar::drag_area("floating-drag"))
            .child(titlebar::window_controls(window))
    }

    /// The documents bar: the scene and the open editors.
    /// Tabs are reordered by dragging them; a dock tab dropped
    /// here becomes a document. With many documents the tabs shrink
    /// (title with "…", whole in the tooltip); if that is not enough the bar scrolls with
    /// the wheel.
    fn render_document_bar(&self, scene: String, window_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = Workspace::global(cx);
        let active = workspace.read(cx).active_document();
        let docs: Vec<(DocumentId, SharedString, DocumentIcon)> = workspace
            .read(cx)
            .documents()
            .iter()
            .filter(|doc| doc.window.is_none())
            .map(|doc| {
                let title = if workspace.read(cx).document_dirty(doc.id) { format!("{} ●", doc.title()).into() } else { doc.title() };
                (doc.id, title, document_icon(&doc.kind, cx))
            })
            .collect();
        // All tabs of equal width, just enough to fit in the
        // window, between a minimum (icon, a bit of title, X) and a maximum.
        let count = docs.len() + 1;
        let available = window_width - titlebar::LOGO_WIDTH - DOCUMENT_BAR_DRAG - count as f32;
        let tab_width = ((available - DOCUMENT_TAB_ACTIVE_EXTRA) / count as f32).clamp(DOCUMENT_TAB_MIN, DOCUMENT_TAB_MAX);
        let width_of = |is_active: bool| if is_active { (tab_width + DOCUMENT_TAB_ACTIVE_EXTRA).min(DOCUMENT_TAB_MAX) } else { tab_width };
        // If even so they do not fit, the bar scrolls: the active tab is brought
        // into view when it changes.
        let active_index = active.and_then(|active| docs.iter().position(|(id, _, _)| *id == active)).map_or(0, |i| i + 1);
        if self.document_shown.get() != Some(active) {
            self.document_shown.set(Some(active));
            self.document_scroll.scroll_to_item(active_index);
        }
        let mut bar = div()
            .id("document-bar")
            .track_scroll(&self.document_scroll)
            .flex()
            .items_end()
            .gap_px()
            .h_full()
            .flex_shrink(1.)
            .min_w(px(0.))
            // No scrollbar: a tab bar scrolls to the active tab.
            .overflow_x_scroll()
            .drag_over::<DragPanel>(|style, _, _, _| style.bg(ui::with_alpha(ui::ACCENT, 0.25)))
            .on_drop::<DragPanel>(|drag, _, cx| {
                // A dock tab (Output Log, Content Browser…) becomes a document.
                if let Some(kind) = crate::panels::Panels::kind_of(drag.panel(), cx) {
                    let workspace = Workspace::global(cx);
                    cx.defer(move |cx| {
                        workspace.update(cx, |this, cx| {
                            this.open_tool_document(kind, cx);
                        })
                    });
                }
            });
        bar = bar.child(
            document_tab(
                "document-scene",
                crate::icons::icon("scene", crate::icons::SCENE_COLOR, 14.).into_any_element(),
                scene.into(),
                active.is_none(),
                crate::icons::SCENE_COLOR,
                width_of(active.is_none()),
            )
            .on_click(|_, _, cx| Workspace::global(cx).update(cx, |this, cx| this.focus_document(None, cx)))
            .on_drop::<DocumentDrag>(|drag, _, cx| {
                let id = drag.id;
                let first = Workspace::global(cx).read(cx).documents().first().map(|doc| doc.id);
                Workspace::global(cx).update(cx, |this, cx| this.move_document(id, first, cx));
            }),
        );
        for (id, title, icon) in docs {
            let close = div()
                .id(("document-close", id as usize))
                .flex_none()
                .px_1()
                .rounded(px(3.))
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .hover(|this| this.bg(rgb(0x444444)).text_color(rgb(0xffffff)))
                .child("✕")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let workspace = Workspace::global(cx);
                    cx.defer(move |cx| workspace.update(cx, |this, cx| this.request_close_document(id, cx)));
                });
            let detach = div()
                .id(("document-detach", id as usize))
                .flex_none()
                .px_1()
                .rounded(px(3.))
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .hover(|this| this.bg(rgb(0x444444)).text_color(rgb(0xffffff)))
                .child("⧉")
                .tooltip(ui::tooltip(tr("Open in its own window")))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let workspace = Workspace::global(cx);
                    cx.defer(move |cx| Workspace::detach_document(&workspace, id, None, cx));
                });
            let preview_title = title.clone();
            let is_active = active == Some(id);
            bar = bar.child(
                document_tab(("document-tab", id as usize), icon.0, title, is_active, icon.1, width_of(is_active))
                    // Detach into a window only from the active tab: on the
                    // others the space stays with the title.
                    .when(is_active, |tab| tab.child(detach))
                    .child(close)
                    .on_click(move |_, _, cx| Workspace::global(cx).update(cx, |this, cx| this.focus_document(Some(id), cx)))
                    .on_drag(DocumentDrag { id, title: preview_title }, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .drag_over::<DocumentDrag>(|style, _, _, _| style.border_l_2().border_color(rgb(ui::ACCENT)))
                    .on_drop::<DocumentDrag>(move |drag, _, cx| {
                        let moved = drag.id;
                        Workspace::global(cx).update(cx, |this, cx| this.move_document(moved, Some(id), cx));
                    }),
            );
        }
        bar
    }

    fn render_status_bar(&self, cx: &mut App) -> impl IntoElement + use<> {
        let session = Session::global(cx);
        let state = session.read(cx);
        let selection = state
            .selected
            .map(|id| trf("Selected: {name}", &[("name", &state.display_name(id))]))
            .unwrap_or_else(|| tr("Nothing selected").to_string());
        let scene = state
            .scene_path
            .as_ref()
            .map(|path| {
                let root = crate::project::ProjectState::global(cx).read(cx).root();
                let shown = root.and_then(|root| path.strip_prefix(root).ok()).unwrap_or(path);
                trf("Scene: {path}", &[("path", &shown.display().to_string().replace(std::path::MAIN_SEPARATOR, "/"))])
            })
            .unwrap_or_else(|| tr("Scene not saved").to_string());
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(drawer::STATUS_BAR_HEIGHT))
            .flex_shrink_0()
            .px_2()
            .bg(rgb(0x1c1c1c))
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .text_xs()
            .text_color(rgb(ui::TEXT_DIM))
            .child(level_status(cx))
            .child(div().flex_shrink_0().text_color(rgb(ui::TEXT)).child(selection))
            .child(div().flex_1())
            // The scene path can be long: it is shortened with "…".
            .child(div().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(scene))
            .children(crate::toasts::activity(cx))
            .children(crate::git::panel::button(cx))
            .child(crate::toasts::bell(cx))
            .child(output_log_button(cx))
    }

    /// The Output Log drawer, above the content and resting on the status bar.
    fn render_drawer(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let drawer = OutputDrawer::global(cx);
        if drawer.read(cx).is_animating() {
            window.request_animation_frame();
        }
        let window_height = f32::from(window.viewport_size().height);
        let full = drawer::clamp_height(crate::settings::Settings::global(cx).output_drawer_height, window_height);
        let height = full * drawer.read(cx).progress();
        let panel = cx.global::<crate::panels::Panels>().output_log.clone();
        let close_drawer = drawer.clone();
        div()
            .id("output-log-drawer")
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(drawer::STATUS_BAR_HEIGHT))
            .h(px(height))
            .overflow_hidden()
            .occlude()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .border_t_2()
            .border_color(rgb(ui::ACCENT))
            .rounded_t(px(6.))
            .shadow_lg()
            .on_mouse_down_out(move |_, _, cx| close_drawer.update(cx, |drawer, cx| drawer.close_by_click(cx)))
            .child(
                // Top edge: dragging it changes the height.
                div()
                    .id("output-log-drawer-resize")
                    .absolute()
                    .top(px(-3.))
                    .left_0()
                    .right_0()
                    .h(px(8.))
                    .cursor_row_resize()
                    .on_mouse_down(gpui::MouseButton::Left, {
                        let drawer = drawer.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            drawer.update(cx, |drawer, _| drawer.resizing = true);
                        }
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(30.))
                    .flex_shrink_0()
                    .bg(rgb(ui::HEADER_BG))
                    .rounded_t(px(6.))
                    .text_sm()
                    .child(tr("Output Log"))
                    .child(div().flex_1())
                    .child(ui::tool_button("drawer-dock", tr("Dock in Layout"), false, |_, _, cx| {
                        OutputDrawer::dock_in_layout(cx)
                    }))
                    .child(ui::tool_button("drawer-close", "✕", false, {
                        let drawer = drawer.clone();
                        move |_, _, cx| drawer.update(cx, |drawer, cx| drawer.set_open(false, cx))
                    })),
            )
            .child(div().flex_1().min_h(px(0.)).child(panel))
    }
}

impl Render for EditorWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let window_id = window.window_handle().window_id();
        self.fullscreen = window.is_fullscreen();
        super::pointer::watch_leaving(window, cx);
        // The preferences font size scales all the text.
        window.set_rem_size(px(crate::settings::Settings::global(cx).rem_size()));
        let workspace = Workspace::global(cx);
        let hover = workspace.read(cx).hover_for(window_id);
        // The bar of Play shows while the level (not an asset document) is in front.
        let level_front = self.main && workspace.read(cx).active_document().is_none() && crate::project::ProjectState::global(cx).read(cx).current.is_some();
        let play_bar = level_front.then(|| crate::panels::viewport::play_toolbar(cx));

        // A document has an Undo of its own: there the level does not answer the keys.
        let (shows_level, just_shown) = workspace.update(cx, |this, _| {
            let document = if self.main { this.active_document() } else { this.entry(window_id).and_then(|entry| entry.document) };
            let before = if document.is_none() { this.level_focus.insert(window_id, self.focus.clone()) } else { this.level_focus.remove(&window_id) };
            (document.is_none(), before.is_none())
        });
        // Back from a document, whose focus is gone with it.
        if shows_level && just_shown {
            window.focus(&self.focus, cx);
        }

        // Capture-phase listeners: they see the mouse release before
        // GPUI ends the drag.
        let listeners = canvas(
            |_, window, cx| Workspace::watch_overlays(window, cx),
            {
                let workspace = workspace.clone();
                move |_, _, window, _| {
                    let up = workspace.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            up.update(cx, |this, cx| this.on_mouse_up(window_id, cx));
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
            // Not on the window itself, where every press on a bar or a menu would take the focus from the panel.
            .when(shows_level, |this| this.child(div().track_focus(&self.focus).absolute().size_0()))
            .on_drag_move::<DragPanel>({
                let workspace = workspace.clone();
                move |event, _, cx| workspace.update(cx, |this, cx| this.on_tab_drag_move(window_id, event, cx))
            })
            .child(listeners)
            .font_family(crate::settings::UI_FONT)
            .when(self.main, |this| this.child(self.render_header(window, cx)))
            // Play, over the level's tabs, while the level is in front.
            .children(play_bar)
            .when(!self.main, |this| this.child(self.render_floating_header(window, cx)))
            // In the main window: the dock of the active document, or of the scene.
            .child(div().flex_1().min_h(px(0.)).child(if self.main {
                workspace.read(cx).main_document_area().unwrap_or_else(|| self.area.clone())
            } else {
                self.area.clone()
            }))
            .when(self.main, |this| this.child(self.render_status_bar(cx)))
            .when(self.main && super::CommandPaletteState::is_open(cx), |this| {
                this.child(super::CommandPaletteState::render(window, cx))
            })
            .when(self.main && OutputDrawer::global(cx).read(cx).is_visible(), |this| {
                this.child(self.render_drawer(window, cx))
            })
            .when(self.main && OutputDrawer::global(cx).read(cx).resizing, |this| {
                this.cursor_row_resize()
                    .on_mouse_move(|event: &MouseMoveEvent, window, cx| {
                        let height = f32::from(window.viewport_size().height);
                        let bottom = height - drawer::STATUS_BAR_HEIGHT;
                        let fraction = (bottom - f32::from(event.position.y)) / height.max(1.);
                        OutputDrawer::set_fraction(fraction, cx);
                    })
                    .on_mouse_up(gpui::MouseButton::Left, |_, _, cx| {
                        OutputDrawer::global(cx).update(cx, |drawer, cx| {
                            drawer.resizing = false;
                            cx.notify();
                        });
                    })
            })
            .children(crate::asset_picker::AssetPicker::render(window, cx))
            .when(self.main, |this| this.children(crate::toasts::render_visible(drawer::STATUS_BAR_HEIGHT, cx)))
            .when(self.main, |this| this.children(crate::git::panel::render_visible(drawer::STATUS_BAR_HEIGHT, window, cx)))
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

/// The "Output Log" button at the bottom of the status bar: click for the
/// drawer, double click to detach it into a window. A dot signals
/// warnings (yellow) or errors (red) not yet seen.
fn output_log_button(cx: &App) -> impl IntoElement {
    let drawer = OutputDrawer::global(cx);
    let open = drawer.read(cx).is_open();
    let counts = Session::global(cx).read(cx).log.problem_counts();
    let (warnings, errors) = drawer.read(cx).unseen(counts);
    let badge = match (warnings, errors) {
        (_, errors) if errors > 0 => Some((ui::ERROR, errors)),
        (warnings, _) if warnings > 0 => Some((ui::WARN, warnings)),
        _ => None,
    };
    div()
        .id("output-log-button")
        .flex()
        .items_center()
        .gap_1()
        .h(px(20.))
        .px_2()
        .rounded(px(3.))
        .cursor_pointer()
        .text_color(rgb(if open { 0xffffff } else { ui::TEXT }))
        .border_1()
        .border_color(rgb(if open { ui::ACCENT } else { 0x3a3a3a }))
        .bg(rgb(if open { 0x1d3d5e } else { 0x262626 }))
        .hover(|this| this.bg(rgb(0x3a3a3a)))
        .child("▤")
        .child(tr("Output Log"))
        .children(badge.map(|(color, count)| {
            div()
                .min_w(px(16.))
                .h(px(14.))
                .px_1()
                .rounded_full()
                .bg(rgb(color))
                .text_color(rgb(0x111111))
                .text_size(px(10.))
                .flex()
                .items_center()
                .justify_center()
                .child(if count > 99 { "99+".to_owned() } else { count.to_string() })
        }))
        .tooltip(ui::tooltip(tr("Click: open or close the Output Log drawer. Double-click: open it in its own window.")))
        .on_click(|event, _, cx| OutputDrawer::on_button_click(event.click_count(), cx))
}

/// A word on what is happening: ready, compiling, loading, playing. With a
/// problem, a click opens the Output Log.
fn level_status(cx: &App) -> impl IntoElement {
    use crate::session::Status;
    let (label, status) = Session::global(cx).read(cx).status();
    let color = match status {
        Status::Ready | Status::Playing => ui::OK,
        Status::Busy => ui::WARN,
        Status::Problem => ui::ERROR,
    };
    div()
        .id("status-level")
        .flex()
        .items_center()
        .gap_2()
        .px_1()
        .rounded(px(3.))
        .child(div().flex_shrink_0().size(px(8.)).rounded_full().bg(rgb(color)))
        .child(div().whitespace_nowrap().text_color(rgb(ui::TEXT)).child(label))
        .when(status == Status::Problem, |this| {
            this.cursor_pointer()
                .hover(|this| this.bg(rgb(0x3a2a2a)))
                .tooltip(ui::tooltip(tr("Show the errors in the Output Log")))
                .on_click(|_, _, cx| OutputDrawer::reveal(cx))
        })
}

/// The hover text of the menu commands that explain themselves (English key for `tr`).
fn command_tooltip(id: &str) -> Option<&'static str> {
    Some(match id {
        "tools.install_blender_addon" => "Install OxideEngine Link in Blender, to send models from Blender to this project",
        "add.cube" | "add.sphere" | "add.plane" | "add.cylinder" | "add.capsule" => {
            "A shape that blocks: characters and physics actors collide with it"
        }
        "add.physics_cube" => "A cube that falls and can be pushed when you press Play",
        "add.physics_sphere" => "A ball that falls, rolls and can be pushed when you press Play",
        "add.third_person_player" => "A player seen from behind, with its camera: press Play and walk with WASD, run with Shift, jump with Space",
        "add.first_person_player" => "A player seen through its eyes, with its camera: press Play and walk with WASD, run with Shift, jump with Space",
        "add.player_start" => "Where the player starts, and comes back to after dying: choose in Details the Actor it is made from",
        "add.camera_rail" => "A camera that travels along a curve: draw the rail in the viewport, set how long it takes in Details",
        "add.audio_emitter" => "A sound in the level: choose its clip in Details, or drag a sound from the Content Browser",
        "window.fullscreen" => "Fill the whole screen with this editor window, without the Windows taskbar; again to go back",
        _ => return None,
    })
}

/// The colour of a command's icon in the menus: what the Add menu adds has the
/// colour of its family, as in the Outliner and the viewport
/// (`oxide_protocol::icon_colors`); the other commands stay grey.
fn command_icon_color(id: &str) -> Option<u32> {
    use oxide_protocol::icon_colors as colors;
    Some(match id {
        "add.empty" => colors::EMPTY,
        "add.cube" | "add.sphere" | "add.plane" | "add.cylinder" | "add.capsule" | "add.physics_cube" | "add.physics_sphere" => colors::MESH,
        "add.terrain" | "add.landscape_path" | "window.landscape" => colors::TERRAIN,
        "add.directional_light" | "add.point_light" | "add.spot_light" => colors::LIGHT,
        "add.camera" | "add.camera_rail" => colors::CAMERA,
        "add.third_person_player" | "add.first_person_player" | "add.player_start" => colors::PLAYER_START,
        "add.sky" => colors::SKY,
        "add.render_settings" => colors::RENDER_SETTINGS,
        "add.zone_sphere" | "add.zone_region" => colors::ZONE,
        "add.ocean" | "add.lake" | "add.river" | "add.flow_domain" | "add.flow_source" | "add.flow_drain" | "window.water" => colors::WATER,
        "add.fog_volume" => colors::FOG,
        "add.reflection_probe" => colors::REFLECTION_PROBE,
        "add.decal" | "add.ground_decal" => colors::DECAL,
        "add.audio_emitter" => colors::AUDIO,
        "add.particle_effect" => colors::PARTICLES,
        "add.gaussian_splat" => colors::SPLAT,
        "add.ui_root" => colors::UI,
        "add.fixture" | "add.projector" | "add.screen" | "add.laser" | "add.laser_zone" => colors::LIVE,
        "file.new_scene" | "file.open_scene" | "file.save_scene" | "file.save_scene_as" => colors::SCENE,
        _ => return None,
    })
}

/// The actors at the end of the Add menu, by category. The players of the engine have
/// commands of their own, which bring a camera too.
fn actor_entries(actors: &[oxide_protocol::actors::ActorEntry], enabled: bool) -> Vec<MenuEntry> {
    let mut out = Vec::new();
    for entry in actors.iter().filter(|entry| entry.error.is_none() && !(entry.engine && entry.category == "Players")) {
        if out.is_empty() {
            out.push(MenuEntry::Separator);
        }
        let actor = entry.actor.clone();
        let category = (!entry.category.is_empty()).then(|| crate::i18n::tr_dyn(&entry.category));
        out.push(MenuEntry::Item {
            label: entry.label.clone().into(),
            icon: Some(crate::icons::actor_icon(&entry.icon)),
            icon_color: Some(crate::icons::ACTOR_COLOR),
            shortcut: category,
            tooltip: (!entry.description.is_empty()).then(|| crate::i18n::tr_dyn(&entry.description)),
            checked: false,
            enabled,
            action: Rc::new(move |_, cx| Session::global(cx).update(cx, |session, cx| session.spawn_asset(actor.clone(), None, None, cx))),
        });
    }
    out
}

/// The icon of the commands that have one, in the menus.
pub fn command_icon(id: &str) -> Option<&'static str> {
    Some(match id {
        "file.open_project" => "project-browser",
        "file.import_assets" => "import-settings",
        "file.package_project" => "package",
        "tools.install_blender_addon" => "blender-link",
        "file.new_scene" | "file.open_scene" | "file.save_scene" | "file.save_scene_as" => "scene",
        "edit.preferences" => "appearance",
        "edit.addons" => "add-on",
        "edit.project_settings" => "project-settings",
        "edit.browse" => "browse",
        "edit.edit_asset" => "open",
        "add.empty" => "empty",
        "add.cube" => "shape-cube",
        "add.sphere" => "shape-sphere",
        "add.plane" => "shape-plane",
        "add.cylinder" => "shape-cylinder",
        "add.capsule" => "shape-capsule",
        "add.physics_cube" => "physics-cube",
        "add.physics_sphere" => "physics-sphere",
        "add.directional_light" => "light-directional",
        "add.point_light" => "light-point",
        "add.spot_light" => "light-spot",
        "add.camera" => "camera",
        "add.camera_rail" => "camera-rail",
        "add.third_person_player" => "player-third-person",
        "add.first_person_player" => "player-first-person",
        "add.player_start" => "player-start",
        "add.render_settings" => "render-settings",
        "add.sky" => "sky",
        "add.zone_sphere" => "zone-sphere",
        "add.zone_region" => "zone-region",
        "add.ocean" => "water-ocean",
        "add.lake" => "water-lake",
        "add.river" => "water-river",
        "add.flow_domain" => "flow-domain",
        "add.flow_source" => "flow-source",
        "add.flow_drain" => "flow-drain",
        "window.water" => "water-ocean",
        "window.vertex_paint" => "vertex-paint",
        "add.fog_volume" => "fog",
        "add.reflection_probe" => "probe",
        "add.decal" | "add.ground_decal" => "decal",
        "add.landscape_path" => "landscape-path",
        "add.procedural" => "procedural-graph",
        "add.audio_emitter" => "audio",
        "add.particle_effect" => "particles",
        "add.gaussian_splat" => "splat",
        "add.terrain" => "terrain",
        "window.landscape" => "terrain",
        "window.console_variables" => "console-variables",
        "window.reference_viewer" | "edit.references" => "references",
        "add.ui_root" => "ui",
        "add.fixture" => "fixture",
        "add.projector" => "projector",
        "add.screen" => "screen",
        "add.laser" => "laser",
        "add.laser_zone" => "laser-zone",
        "viewport.game_view" => "game-view",
        "viewport.look_through" => "look-through",
        "live.laser_stop" => "laser-stop",
        "live.show" => "show-mode",
        "live.show_launch" => "show-launch",
        "window.outputs" => "outputs",
        "window.command_palette" => "keyboard",
        "window.fullscreen" => "fullscreen",
        "play.toggle" => "play",
        "play.simulate" => "simulate",
        "play.stop" => "stop",
        "play.eject" => "eject",
        "game.restart" => "compile",
        "game.reload" => "restart",
        "help.shortcuts" => "keyboard",
        "help.project_readme" => "readme",
        "help.open_logs_folder" => "logs-folder",
        "help.changelog" => "changelog",
        "help.check_updates" => "update",
        "help.about" => "info",
        _ => return None,
    })
}

/// A tab of the documents bar dragged to reorder it.
#[derive(Clone)]
struct DocumentDrag {
    id: DocumentId,
    title: SharedString,
}

impl Render for DocumentDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().px_2().py_1().rounded(px(3.)).bg(rgb(ui::SELECTED)).text_sm().text_color(rgb(0xffffff)).child(self.title.clone())
    }
}

/// Icon and color of a document.
struct DocumentIcon(AnyElement, u32);

fn document_icon(kind: &DocumentKind, cx: &App) -> DocumentIcon {
    match kind {
        DocumentKind::Asset(path, asset) => {
            let look = crate::addons::document::look(path, *asset, cx);
            DocumentIcon(crate::icons::icon(look.icon, look.color, 14.).into_any_element(), look.color)
        }
        DocumentKind::Tool(panel) => DocumentIcon(crate::icons::icon(panel.icon(), 0xb8b8b8, 14.).into_any_element(), ui::ACCENT),
    }
}

/// The space to the right of the document tabs from which the window is dragged.
const DOCUMENT_BAR_DRAG: f32 = 40.;
/// Room left under an open menu of the menu bar: the header above it and
/// a gap from the bottom edge of the window.
const MENU_MARGIN: f32 = 2. * titlebar::ROW_HEIGHT + 8.;
/// A narrower document tab: icon, a bit of title and the X.
const DOCUMENT_TAB_MIN: f32 = 96.;
/// Extra for the active tab: the button to detach it and a bit of title.
const DOCUMENT_TAB_ACTIVE_EXTRA: f32 = 56.;
const DOCUMENT_TAB_MAX: f32 = 260.;

/// A tab of the documents bar; the active one has the top border
/// in the document color. It is `width` wide: the title is shortened with "…" and
/// whole it is in the tooltip.
fn document_tab(
    id: impl Into<gpui::ElementId>,
    icon: AnyElement,
    title: SharedString,
    active: bool,
    color: u32,
    width: f32,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .w(px(width))
        .items_center()
        .gap_2()
        .h(px(titlebar::ROW_HEIGHT - 2.))
        .mt(px(2.))
        .px_3()
        .tooltip(ui::tooltip(title.clone()))
        .rounded_t(px(4.))
        .cursor_pointer()
        .bg(rgb(if active { ui::PANEL_BG } else { 0x1c1c1c }))
        .border_t_2()
        .border_color(rgb(if active { color } else { 0x1c1c1c }))
        .text_sm()
        .text_color(rgb(if active { ui::TEXT } else { ui::TEXT_DIM }))
        .hover(|this| this.text_color(rgb(ui::TEXT)))
        .child(div().flex_none().child(icon))
        .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(title))
}

/// `ctrl-shift-d` → `Ctrl+Shift+D`, as written in the Windows menus.
pub fn display_keystroke(key: &str) -> String {
    key.split(' ')
        .map(|chord| {
            chord
                .split('-')
                .map(|part| match part {
                    "ctrl" => "Ctrl".to_owned(),
                    "shift" => "Shift".to_owned(),
                    "alt" => "Alt".to_owned(),
                    "space" => "Space".to_owned(),
                    "escape" => "Esc".to_owned(),
                    "delete" => "Del".to_owned(),
                    other => {
                        let mut chars = other.chars();
                        match chars.next() {
                            Some(first) => first.to_uppercase().chain(chars).collect(),
                            None => String::new(),
                        }
                    }
                })
                .collect::<Vec<_>>()
                .join("+")
        })
        .collect::<Vec<_>>()
        .join(" ")
}
