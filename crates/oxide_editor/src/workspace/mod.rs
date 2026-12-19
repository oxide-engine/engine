//! The editor windows and the docking between windows, Unreal style.
//!
//! Inside a window the docking is that of `gpui-component` (`DockArea`):
//! resizable splits, tab groups, reordering and drop on the edges with its
//! indicators, tree serialization. What `gpui-component` does not do,
//! and lives here:
//!
//! - a tab dragged out of the window becomes a **floating window**
//!   (a new GPUI window with its own `DockArea`);
//! - a tab dragged from one window to another **re-docks** into the
//!   panel under the cursor (in the center as a tab, on the edges as a split),
//!   with an indicator drawn in the destination window;
//! - the layout of all the windows is saved to a JSON file and restored.
//!
//! GPUI captures the mouse in the window where the drag started:
//! the other windows receive no events. For this reason the drop target is
//! computed with Win32 from the cursor position on the screen.

pub mod documents;
pub mod drawer;
mod layout;
mod overlays;
mod palette;
mod tabs;
pub mod titlebar;
pub mod unsaved;
mod window;

pub use drawer::OutputDrawer;
pub use palette::CommandPaletteState;
pub use window::{EditorWindow, display_keystroke};

use crate::panels::{PanelBounds, PanelKind, Panels};
use crate::win32;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, DragMoveEvent, Entity, Global, Pixels, Point,
    TitlebarOptions, Window, WindowBounds, WindowId, WindowOptions, point, px, size,
};
use gpui_component::Root;
use gpui_component::dock::{
    DockArea, DockAreaState, DockLayout, DockPlacement, DockSkin, DragPanel, InsertTarget, PanelId, PanelStyle,
};
use layout::{DOCK_VERSION, LAYOUT_VERSION, LayoutFile, SavedBounds, WindowLayout};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct WindowEntry {
    pub handle: AnyWindowHandle,
    pub id: WindowId,
    pub area: Entity<DockArea>,
    pub hwnd: isize,
    pub main: bool,
    /// Last known position, updated when the window moves.
    pub bounds: Option<Bounds<Pixels>>,
    pub maximized: bool,
    /// A window that hosts a detached document.
    pub document: Option<documents::DocumentId>,
}

/// A tab being dragged, until the mouse is released.
struct TabDrag {
    panel: PanelKind,
    source: WindowId,
}

/// The drop indicator drawn in a window other than the one of the drag.
#[derive(Clone, Copy, PartialEq)]
pub struct Hover {
    pub window: WindowId,
    pub rect: Bounds<Pixels>,
}

/// Where a tab is dropped.
enum DropTarget {
    /// Over the window it started from: the `gpui-component` dock handles it.
    Source,
    Window {
        window: WindowId,
        /// The panel under the cursor and the point, in window coordinates.
        over: Option<(PanelKind, Bounds<Pixels>, Point<Pixels>)>,
    },
    /// Outside every editor window: new floating window.
    Outside { screen: (i32, i32) },
}

pub struct Workspace {
    windows: Vec<WindowEntry>,
    next_floating: usize,
    drag: Option<TabDrag>,
    hover: Option<Hover>,
    /// The viewport drawn in every window (see `overlays.rs`).
    viewports: HashMap<WindowId, gpui::Hitbox>,
    /// The floating window the user is dragging by the title bar.
    moving: Option<WindowId>,
    last_saved: Option<String>,
    /// False while the startup splash is open: the windows are created
    /// hidden and all appear together with [`Workspace::reveal`].
    revealed: bool,
    /// The open documents, in the order of the bar (see `documents.rs`).
    documents: Vec<documents::Document>,
    /// The document shown in the main window; `None`: the scene.
    active_document: Option<documents::DocumentId>,
    next_document: documents::DocumentId,
}

struct GlobalWorkspace(Entity<Workspace>);

impl Global for GlobalWorkspace {}

enum WindowContent {
    Default,
    Saved(DockAreaState),
    Panel(PanelKind),
    Document(documents::DocumentKind),
}

const SAVE_INTERVAL: Duration = Duration::from_secs(1);
/// How long to wait for the game to leave a window that is about to close.
const GUEST_TIMEOUT: Duration = Duration::from_secs(3);

impl Workspace {
    /// Opens the windows from the saved layout (or the default one) and returns
    /// the HWND of the main window. With `visible` false they stay hidden
    /// (behind the splash) until [`Workspace::reveal`]; the game attaches
    /// to the main window anyway.
    pub fn init(visible: bool, cx: &mut App) -> Option<isize> {
        let workspace = cx.new(|cx| {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(SAVE_INTERVAL).await;
                    if this.update(cx, |this: &mut Workspace, cx| this.save_if_changed(cx)).is_err() {
                        return;
                    }
                }
            })
            .detach();
            Self {
                windows: Vec::new(),
                next_floating: 1,
                drag: None,
                hover: None,
                viewports: HashMap::new(),
                moving: None,
                last_saved: None,
                revealed: visible,
                documents: Vec::new(),
                active_document: None,
                next_document: 1,
            }
        });
        cx.set_global(GlobalWorkspace(workspace.clone()));
        let main = Self::restore(&workspace, cx);
        // The documents open at the last close, after the windows.
        if let Some(file) = layout::read_layout() {
            Self::restore_documents(&workspace, file.documents, cx);
        }
        workspace.update(cx, |workspace, cx| {
            workspace.add_asset_panels_once(cx);
            workspace.add_render_panels_once(cx);
            workspace.add_audio_panel_once(cx);
            workspace.add_particles_panel_once(cx);
            workspace.add_animation_panel_once(cx);
        });
        main
    }

    pub fn global(cx: &App) -> Entity<Workspace> {
        cx.global::<GlobalWorkspace>().0.clone()
    }

    /// `None` until a project is open (the Project Browser is showing).
    pub fn try_global(cx: &App) -> Option<Entity<Workspace>> {
        cx.try_global::<GlobalWorkspace>().map(|global| global.0.clone())
    }

    /// Shows the open windows hidden by `init`: floating ones first, then
    /// the main one, which stays in front. GPUI remembers the position and the
    /// maximized state requested while they were hidden.
    pub fn reveal(cx: &mut App) {
        let Some(workspace) = Self::try_global(cx) else { return };
        if workspace.read(cx).revealed {
            return;
        }
        workspace.update(cx, |this, _| this.revealed = true);
        let mut windows = workspace.read(cx).windows.clone();
        windows.sort_by_key(|entry| entry.main);
        for entry in windows {
            let _ = entry.handle.update(cx, |_, window, _| window.activate_window());
        }
    }

    /// The windows open outside `update`: their first draw reads
    /// the `Workspace`.
    fn restore(this: &Entity<Self>, cx: &mut App) -> Option<isize> {
        let saved = layout::read_layout();
        let known = |name: &str| PanelKind::from_name(name).is_some();
        let mut seen = HashSet::new();
        let main_hwnd = match saved {
            Some(mut file) => {
                layout::dedup_panels(&mut file.main.dock.center, &mut seen, &known);
                let main = Self::open_window(this, true, file.main.bounds.map(SavedBounds::to_bounds), WindowContent::Saved(file.main.dock), cx)?;
                if file.main.maximized {
                    let _ = main.handle.update(cx, |_, window, _| window.zoom_window());
                }
                for mut floating in file.floating {
                    layout::dedup_panels(&mut floating.dock.center, &mut seen, &known);
                    if layout::panel_names(&floating.dock.center).is_empty() {
                        continue;
                    }
                    Self::open_window(this, false, floating.bounds.map(SavedBounds::to_bounds), WindowContent::Saved(floating.dock), cx);
                }
                main.hwnd
            }
            None => Self::open_window(this, true, None, WindowContent::Default, cx)?.hwnd,
        };
        Some(main_hwnd)
    }

    fn open_window(
        this: &Entity<Self>,
        main: bool,
        bounds: Option<Bounds<Pixels>>,
        content: WindowContent,
        cx: &mut App,
    ) -> Option<WindowEntry> {
        let bounds = bounds.unwrap_or_else(|| Bounds::centered(None, size(px(1440.), px(900.)), cx));
        // A window detached near the edge, or saved on a monitor that
        // no longer exists, must stay fully visible.
        let bounds = keep_on_screen(bounds);
        let (id, title) = if main {
            ("main".to_owned(), "Oxide Editor".to_owned())
        } else {
            let n = this.update(cx, |this, _| {
                this.next_floating += 1;
                this.next_floating - 1
            });
            (format!("floating-{n}"), "Oxide Editor".to_owned())
        };
        let visible = this.read(cx).revealed;
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            // No Windows bar: the editor draws the header (titlebar.rs).
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                appears_transparent: true,
                ..Default::default()
            }),
            show: visible,
            focus: visible,
            ..Default::default()
        };
        let mut created: Option<(Entity<DockArea>, isize)> = None;
        let handle = cx
            .open_window(options, |window, cx| {
                let area = new_area(id, window, cx);
                let document = match &content {
                    WindowContent::Document(kind) => Some(kind.clone()),
                    _ => None,
                };
                area.update(cx, |area, cx| match content {
                    WindowContent::Default => area.set_center(default_layout(cx), window, cx),
                    WindowContent::Saved(state) => {
                        if area.load(state, window, cx).is_err() {
                            area.set_center(default_layout(cx), window, cx);
                        }
                    }
                    WindowContent::Panel(kind) => {
                        area.set_center(DockLayout::tabs().panel_view(Panels::handle(kind, cx), cx), window, cx)
                    }
                    WindowContent::Document(_) => {}
                });
                if let Some(kind) = &document {
                    documents::fill(&area, kind, window, cx);
                }
                created = Some((area.clone(), win32::hwnd_of(window).unwrap_or_default()));
                let view = cx.new(|cx| EditorWindow::new(area, main, window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            })
            .ok()?;
        let (area, hwnd) = created?;
        let entry = WindowEntry {
            handle: handle.into(),
            id: handle.window_id(),
            area,
            hwnd,
            main,
            bounds: Some(bounds),
            maximized: false,
            document: None,
        };
        this.update(cx, |this, _| this.windows.push(entry.clone()));
        Some(entry)
    }

    pub fn entry(&self, id: WindowId) -> Option<&WindowEntry> {
        self.windows.iter().find(|entry| entry.id == id)
    }

    /// The open windows, the main one first.
    pub fn windows(&self) -> &[WindowEntry] {
        &self.windows
    }

    pub(crate) fn main_entry(&self) -> Option<&WindowEntry> {
        self.windows.iter().find(|entry| entry.main)
    }

    pub fn hover_for(&self, window: WindowId) -> Option<Hover> {
        self.hover.filter(|hover| hover.window == window)
    }

    /// Records the new position; `true` if the window moved without
    /// changing size (a drag, not a resize).
    pub fn report_bounds(&mut self, window: WindowId, bounds: WindowBounds) -> bool {
        let Some(entry) = self.windows.iter_mut().find(|entry| entry.id == window) else {
            return false;
        };
        let (new, maximized) = match bounds {
            WindowBounds::Windowed(bounds) => (bounds, false),
            WindowBounds::Maximized(bounds) | WindowBounds::Fullscreen(bounds) => (bounds, true),
        };
        let moved = entry.bounds.is_some_and(|old| old.size == new.size && old.origin != new.origin);
        entry.bounds = Some(new);
        entry.maximized = maximized;
        moved && !maximized
    }

    // ---- Panels ---------------------------------------------------------

    /// The window that contains the panel, if it is open.
    pub fn locate(&self, kind: PanelKind, cx: &App) -> Option<WindowEntry> {
        let id = Panels::id(kind, cx);
        self.windows.iter().find(|entry| entry.area.read(cx).panel(id).is_some()).cloned()
    }

    /// Window menu: shows the panel if it is open, otherwise puts it back
    /// in the main window.
    /// Brings the panel to the front, adding it to the main window if
    /// missing. Deferred to the end of the event: called from a click on an element of
    /// a window (double click in the Content Browser, buttons), updating it
    /// right away would fail silently because it is already being updated.
    pub fn show_panel(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        let this = cx.entity();
        cx.defer(move |cx| this.update(cx, |this, cx| this.show_panel_now(kind, cx)));
    }

    /// Like [`Self::show_panel`], right away: for whoever is not inside a window event (control API).
    pub fn show_panel_now(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        // A tool that became a document: the document is brought to the front.
        if let Some(document) = self.document_with_panel(kind, cx) {
            self.focus_document(Some(document), cx);
            return;
        }
        let id = Panels::id(kind, cx);
        if let Some(entry) = self.locate(kind, cx) {
            let _ = entry.handle.update(cx, |_, window, cx| {
                entry.area.update(cx, |area, cx| area.select_panel(id, window, cx));
                window.activate_window();
            });
            return;
        }
        let Some(main) = self.main_entry().cloned() else { return };
        let _ = main.handle.update(cx, |_, window, cx| {
            main.area.update(cx, |area, cx| {
                area.add_panel_view(Panels::handle(kind, cx), DockPlacement::Center, None, window, cx);
                // Panels used while watching the viewport never cover it:
                // the terrain tools go beside Details, the Live panel (wide
                // meters) goes under the viewport, next to the Content Browser.
                let neighbour = match kind {
                    PanelKind::Landscape | PanelKind::LevelSettings => Some(PanelKind::Details),
                    PanelKind::Live | PanelKind::Outputs | PanelKind::FindInProject | PanelKind::TrackTimeline | PanelKind::Water => Some(PanelKind::ContentBrowser),
                    _ => None,
                };
                if let Some(node) = neighbour.and_then(|neighbour| find_group(area, Panels::id(neighbour, cx))) {
                    area.move_panel(id, InsertTarget::Tabs { node, ix: None, activate: true }, window, cx);
                }
            });
        });
    }

    /// Detaches the panel into a floating window at the center of the main
    /// window: from the dock if it is there, otherwise (drawer, or closed) by opening
    /// a new window.
    pub fn float_panel(this: &Entity<Self>, kind: PanelKind, cx: &mut App) {
        let main = this.read(cx).main_entry().cloned();
        let screen = main
            .as_ref()
            .and_then(|main| win32::client_rect(main.hwnd))
            .map(|(x, y, width, height)| (x + width / 3, y + height / 4))
            .unwrap_or((200, 200));
        if let Some(source) = this.read(cx).locate(kind, cx) {
            Self::tear_off(this, kind, source.id, screen, cx);
            return;
        }
        let scale = main.map(|main| win32::scale_factor(main.hwnd)).unwrap_or(1.);
        let origin = point(px(screen.0 as f32 / scale), px(screen.1 as f32 / scale));
        Self::open_window(this, false, Some(Bounds::new(origin, size(px(720.), px(360.)))), WindowContent::Panel(kind), cx);
    }

    /// Puts the panel back in the main window, in a new group below
    /// the viewport (where Unreal keeps the Output Log); without a viewport, in the first
    /// group.
    /// A layout saved before the Content Browser and Import
    /// Settings existed receives them once; then, if the user closes them, they stay closed.
    pub fn add_asset_panels_once(&mut self, cx: &mut Context<Self>) {
        if crate::settings::Settings::global(cx).content_panels_added {
            return;
        }
        if self.locate(PanelKind::ContentBrowser, cx).is_none() {
            self.dock_below_viewport(PanelKind::ContentBrowser, cx);
        }
        if self.locate(PanelKind::ImportSettings, cx).is_none()
            && let Some(main) = self.main_entry().cloned()
        {
            let id = Panels::id(PanelKind::ImportSettings, cx);
            let details = Panels::id(PanelKind::Details, cx);
            let _ = main.handle.update(cx, |_, window, cx| {
                main.area.update(cx, |area, cx| {
                    area.add_panel_view(Panels::handle(PanelKind::ImportSettings, cx), DockPlacement::Center, None, window, cx);
                    if let Some(node) = find_group(area, details) {
                        area.move_panel(id, InsertTarget::Tabs { node, ix: None, activate: false }, window, cx);
                    }
                });
            });
        }
        crate::settings::update(cx, |settings| settings.content_panels_added = true);
    }

    /// Render Settings and Lights, once, as tabs next to Details.
    pub fn add_render_panels_once(&mut self, cx: &mut Context<Self>) {
        if crate::settings::Settings::global(cx).render_panels_added {
            return;
        }
        if let Some(main) = self.main_entry().cloned() {
            let details = Panels::id(PanelKind::Details, cx);
            for kind in [PanelKind::RenderSettings, PanelKind::Lights] {
                if self.locate(kind, cx).is_some() {
                    continue;
                }
                let id = Panels::id(kind, cx);
                let _ = main.handle.update(cx, |_, window, cx| {
                    main.area.update(cx, |area, cx| {
                        area.add_panel_view(Panels::handle(kind, cx), DockPlacement::Center, None, window, cx);
                        if let Some(node) = find_group(area, details) {
                            area.move_panel(id, InsertTarget::Tabs { node, ix: None, activate: false }, window, cx);
                        }
                    });
                });
            }
        }
        crate::settings::update(cx, |settings| settings.render_panels_added = true);
    }

    /// Audio Mixer, once, as a tab next to the Content Browser
    /// (like `add_render_panels_once`).
    pub fn add_audio_panel_once(&mut self, cx: &mut Context<Self>) {
        if crate::settings::Settings::global(cx).audio_panel_added {
            return;
        }
        if self.locate(PanelKind::AudioMixer, cx).is_none()
            && let Some(main) = self.main_entry().cloned()
        {
            let id = Panels::id(PanelKind::AudioMixer, cx);
            let neighbour = Panels::id(PanelKind::ContentBrowser, cx);
            let _ = main.handle.update(cx, |_, window, cx| {
                main.area.update(cx, |area, cx| {
                    area.add_panel_view(Panels::handle(PanelKind::AudioMixer, cx), DockPlacement::Center, None, window, cx);
                    if let Some(node) = find_group(area, neighbour) {
                        area.move_panel(id, InsertTarget::Tabs { node, ix: None, activate: false }, window, cx);
                    }
                });
            });
        }
        crate::settings::update(cx, |settings| settings.audio_panel_added = true);
    }

    /// Particles, once, as a tab next to Details.
    pub fn add_particles_panel_once(&mut self, cx: &mut Context<Self>) {
        if crate::settings::Settings::global(cx).particles_panel_added {
            return;
        }
        if self.locate(PanelKind::Particles, cx).is_none()
            && let Some(main) = self.main_entry().cloned()
        {
            let details = Panels::id(PanelKind::Details, cx);
            let id = Panels::id(PanelKind::Particles, cx);
            let _ = main.handle.update(cx, |_, window, cx| {
                main.area.update(cx, |area, cx| {
                    area.add_panel_view(Panels::handle(PanelKind::Particles, cx), DockPlacement::Center, None, window, cx);
                    if let Some(node) = find_group(area, details) {
                        area.move_panel(id, InsertTarget::Tabs { node, ix: None, activate: false }, window, cx);
                    }
                });
            });
        }
        crate::settings::update(cx, |settings| settings.particles_panel_added = true);
    }

    /// Animation, once, as a tab next to Details.
    pub fn add_animation_panel_once(&mut self, cx: &mut Context<Self>) {
        if crate::settings::Settings::global(cx).animation_panel_added {
            return;
        }
        if self.locate(PanelKind::Animation, cx).is_none()
            && let Some(main) = self.main_entry().cloned()
        {
            let details = Panels::id(PanelKind::Details, cx);
            let id = Panels::id(PanelKind::Animation, cx);
            let _ = main.handle.update(cx, |_, window, cx| {
                main.area.update(cx, |area, cx| {
                    area.add_panel_view(Panels::handle(PanelKind::Animation, cx), DockPlacement::Center, None, window, cx);
                    if let Some(node) = find_group(area, details) {
                        area.move_panel(id, InsertTarget::Tabs { node, ix: None, activate: false }, window, cx);
                    }
                });
            });
        }
        crate::settings::update(cx, |settings| settings.animation_panel_added = true);
    }

    pub fn dock_below_viewport(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        if self.locate(kind, cx).is_some() {
            self.show_panel(kind, cx);
            return;
        }
        let Some(main) = self.main_entry().cloned() else { return };
        let id = Panels::id(kind, cx);
        let viewport = Panels::id(PanelKind::Viewport, cx);
        let _ = main.handle.update(cx, |_, window, cx| {
            main.area.update(cx, |area, cx| {
                area.add_panel_view(Panels::handle(kind, cx), DockPlacement::Center, None, window, cx);
                if let Some(node) = find_group(area, viewport) {
                    let target = InsertTarget::Split {
                        node,
                        placement: gpui_component::Placement::Bottom,
                        size: Some(px(240.)),
                    };
                    area.move_panel(id, target, window, cx);
                }
                area.select_panel(id, window, cx);
            });
        });
    }

    /// Closes the panel, like the X of its tab. A floating window
    /// left empty is closed.
    pub fn close_panel(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        let Some(entry) = self.locate(kind, cx) else { return };
        let _ = entry.handle.update(cx, |_, window, cx| {
            entry.area.update(cx, |area, cx| Panels::remove_from(kind, area, window, cx));
        });
        self.close_if_empty(entry.id, cx);
    }

    /// Closes the floating windows and restores the default layout.
    pub fn reset_layout(&mut self, cx: &mut Context<Self>) {
        let floating: Vec<WindowEntry> = self.windows.iter().filter(|entry| !entry.main).cloned().collect();
        for entry in floating {
            self.close_floating(entry.id, cx);
        }
        let Some(main) = self.main_entry().cloned() else { return };
        let _ = main.handle.update(cx, |_, window, cx| {
            main.area.update(cx, |area, cx| area.set_center(default_layout(cx), window, cx));
        });
        cx.notify();
    }

    /// Closes a floating window. First its panels leave the dock
    /// (the viewport hides); then, if the game is still in there, it is
    /// asked to move to the main window and the window is destroyed only
    /// when it has done so: destroying the parent would also destroy the
    /// game window, and Bevy would stop updating.
    fn close_floating(&mut self, id: WindowId, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(id).cloned() else { return };
        if entry.main {
            return;
        }
        let _ = entry.handle.update(cx, |_, window, cx| clear_area(&entry.area, window, cx));
        if self.retire(&entry, cx) {
            let _ = entry.handle.update(cx, |_, window, _| window.remove_window());
        }
        cx.notify();
    }

    /// Removes the window from the workspace. `true` if it can be destroyed right away;
    /// otherwise the destruction is already scheduled for when the game has
    /// left.
    fn retire(&mut self, entry: &WindowEntry, cx: &mut Context<Self>) -> bool {
        self.windows.retain(|candidate| candidate.id != entry.id);
        self.viewports.remove(&entry.id);
        if self.hover.is_some_and(|hover| hover.window == entry.id) {
            self.hover = None;
        }
        let guests = win32::foreign_children(entry.hwnd);
        let Some(main_hwnd) = self.main_entry().map(|main| main.hwnd) else {
            return true;
        };
        if guests.is_empty() {
            return true;
        }
        // The viewport, if it was docked elsewhere, will redraw there and the
        // game will follow that request, more recent than this one.
        crate::session::Session::global(cx).read(cx).viewport.park(main_hwnd);
        win32::move_off_screen(entry.hwnd);
        let handle = entry.handle;
        let floating = entry.hwnd;
        cx.spawn(async move |_, cx| {
            let started = Instant::now();
            while guests.iter().any(|guest| win32::is_child_of(*guest, floating))
                && started.elapsed() < GUEST_TIMEOUT
            {
                cx.background_executor().timer(Duration::from_millis(20)).await;
            }
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        })
        .detach();
        false
    }

    /// The X of the last tab of a floating window closes the window.
    pub fn close_window(&mut self, id: WindowId, cx: &mut Context<Self>) {
        // The window of a detached document: the document is closed.
        if let Some(document) = self.document_of_window(id) {
            self.request_close_document(document, cx);
            return;
        }
        self.close_floating(id, cx);
        self.save_now(cx);
    }

    /// The user closed a floating window with its X. `true` if the
    /// window can be closed right away.
    pub fn floating_closed_by_user(&mut self, id: WindowId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // The X of a detached document closes the document.
        if let Some(document) = self.document_of_window(id) {
            let workspace = cx.entity();
            cx.defer(move |cx| workspace.update(cx, |this, cx| this.request_close_document(document, cx)));
            return false;
        }
        let Some(entry) = self.entry(id).cloned() else { return true };
        clear_area(&entry.area, window, cx);
        let now = self.retire(&entry, cx);
        self.save_now(cx);
        now
    }

    /// A floating window left without panels is closed.
    pub fn close_if_empty(&mut self, id: WindowId, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(id) else { return };
        if entry.main || entry.document.is_some() || !area_panels(&entry.area.read(cx)).is_empty() {
            return;
        }
        self.close_floating(id, cx);
    }

    // ---- Dragging between windows --------------------------------------

    pub fn on_tab_drag_move(&mut self, source: WindowId, event: &DragMoveEvent<DragPanel>, cx: &mut Context<Self>) {
        let Some(panel) = Panels::kind_of(event.drag(cx).panel(), cx) else {
            return;
        };
        if self.drag.is_none() {
            // Start of the drag: all the windows redraw, so that
            // the viewport (wherever it is) hides and lets the indicators show.
            cx.refresh_windows();
        }
        self.drag = Some(TabDrag { panel, source });
        let hover = match self.drop_target(source, cx) {
            DropTarget::Window {
                window,
                over: Some((_, bounds, at)),
            } => Some(Hover {
                window,
                rect: layout::zone_rect(bounds, layout::drop_zone(bounds, at)),
            }),
            DropTarget::Window { window, over: None } => self.entry(window).and_then(|entry| entry.bounds).map(|bounds| Hover {
                window,
                rect: Bounds::new(point(px(0.), px(0.)), bounds.size),
            }),
            _ => None,
        };
        if hover != self.hover {
            let previous = self.hover;
            self.hover = hover;
            for window in [previous.map(|h| h.window), hover.map(|h| h.window)].into_iter().flatten() {
                self.refresh_window(window, cx);
            }
        }
    }

    /// Mouse release in the `source` window, before GPUI ends the
    /// drag.
    pub fn on_mouse_up(&mut self, source: WindowId, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        if let Some(hover) = self.hover.take() {
            self.refresh_window(hover.window, cx);
        }
        if drag.source != source {
            return;
        }
        let target = self.drop_target(source, cx);
        let panel = drag.panel;
        // The dock is still handling the event: the changes to the areas are made afterwards.
        let workspace = cx.entity();
        cx.defer(move |cx| {
            match target {
                DropTarget::Source => {}
                DropTarget::Window { window, over } => {
                    workspace.update(cx, |this, cx| this.dock_into(panel, source, window, over, cx))
                }
                // Opens a window: it must be done outside `update`.
                DropTarget::Outside { screen } => Self::tear_off(&workspace, panel, source, screen, cx),
            }
            cx.refresh_windows();
        });
    }

    /// A window moved. If it is floating and the left button is
    /// pressed, the user is dragging it: as in Unreal, releasing it over
    /// another editor window docks its panels into it. (The dock
    /// does not let the last tab of an area be dragged, so for a window
    /// with a single tab it is also the only way to bring it back.)
    pub fn on_window_moved(&mut self, id: WindowId, cx: &mut Context<Self>) {
        if self.moving.is_some() || !win32::left_button_down() {
            return;
        }
        if self.entry(id).is_none_or(|entry| entry.main) {
            return;
        }
        self.moving = Some(id);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(30)).await;
                let keep_going = this
                    .update(cx, |this: &mut Workspace, cx| this.track_window_move(id, cx))
                    .unwrap_or(false);
                if !keep_going {
                    return;
                }
            }
        })
        .detach();
    }

    fn track_window_move(&mut self, id: WindowId, cx: &mut Context<Self>) -> bool {
        let target = self.target_under_cursor(id, cx);
        if win32::left_button_down() {
            let hover = target.map(|(window, over)| Hover {
                window,
                rect: match over {
                    Some((_, bounds, at)) => layout::zone_rect(bounds, layout::drop_zone(bounds, at)),
                    None => self
                        .entry(window)
                        .and_then(|entry| entry.bounds)
                        .map(|bounds| Bounds::new(point(px(0.), px(0.)), bounds.size))
                        .unwrap_or_default(),
                },
            });
            if hover != self.hover {
                let previous = self.hover;
                self.hover = hover;
                for window in [previous.map(|h| h.window), hover.map(|h| h.window)].into_iter().flatten() {
                    self.refresh_window(window, cx);
                }
            }
            return true;
        }
        // Rilasciata.
        self.moving = None;
        if let Some(hover) = self.hover.take() {
            self.refresh_window(hover.window, cx);
        }
        if let Some(target) = target {
            self.drop_window(id, target, cx);
        }
        false
    }

    /// A floating window released over another editor window:
    /// its panels dock into it and it closes. The first panel goes
    /// where `over` says (the panel and the point under the cursor), the others
    /// next to it as tabs.
    pub fn drop_window(
        &mut self,
        id: WindowId,
        (window, over): (WindowId, Option<(PanelKind, Bounds<Pixels>, Point<Pixels>)>),
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.entry(id).cloned() else { return };
        let mut panels: Vec<PanelKind> = area_panels(&entry.area.read(cx))
            .into_iter()
            .filter_map(|panel| Panels::kind_of(panel, cx))
            .collect();
        if let Some(first) = panels.first().copied() {
            self.dock_into(first, id, window, over, cx);
            panels.remove(0);
            let beside = PanelBounds::of(cx, first).map(|(_, bounds)| (first, bounds, bounds.center()));
            for panel in panels {
                self.dock_into(panel, id, window, beside, cx);
            }
        }
        self.close_if_empty(id, cx);
        cx.refresh_windows();
    }

    /// The editor window (other than `exclude`) under the cursor, with the
    /// panel a drop would land on. It looks at the window rectangles
    /// instead of `WindowFromPoint`, because the dragged window is exactly
    /// what is under the cursor.
    fn target_under_cursor(
        &self,
        exclude: WindowId,
        cx: &App,
    ) -> Option<(WindowId, Option<(PanelKind, Bounds<Pixels>, Point<Pixels>)>)> {
        self.target_at(exclude, win32::cursor_position()?, cx)
    }

    /// Like [`Self::target_under_cursor`], for any point of the screen
    /// (physical pixels).
    pub fn target_at(
        &self,
        exclude: WindowId,
        (x, y): (i32, i32),
        cx: &App,
    ) -> Option<(WindowId, Option<(PanelKind, Bounds<Pixels>, Point<Pixels>)>)> {
        // Floating ones are usually above the main one: they are checked first.
        let mut candidates: Vec<&WindowEntry> = self.windows.iter().filter(|entry| entry.id != exclude).collect();
        candidates.sort_by_key(|entry| !entry.main);
        candidates.into_iter().rev().find_map(|entry| {
            let (ox, oy, width, height) = win32::client_rect(entry.hwnd)?;
            if x < ox || y < oy || x >= ox + width || y >= oy + height {
                return None;
            }
            let scale = win32::scale_factor(entry.hwnd);
            let local = point(px((x - ox) as f32 / scale), px((y - oy) as f32 / scale));
            let over = PanelBounds::panel_at(cx, entry.id, local).map(|(kind, bounds)| (kind, bounds, local));
            Some((entry.id, over))
        })
    }

    fn drop_target(&self, source: WindowId, cx: &App) -> DropTarget {
        let Some(screen) = win32::cursor_position() else {
            return DropTarget::Source;
        };
        let Some(under) = win32::top_level_window_at(screen.0, screen.1) else {
            return DropTarget::Outside { screen };
        };
        let Some(entry) = self.windows.iter().find(|entry| entry.hwnd == under) else {
            return DropTarget::Outside { screen };
        };
        if entry.id == source {
            return DropTarget::Source;
        }
        let over = win32::client_origin(entry.hwnd).and_then(|(ox, oy)| {
            let scale = win32::scale_factor(entry.hwnd);
            let local = point(px((screen.0 - ox) as f32 / scale), px((screen.1 - oy) as f32 / scale));
            PanelBounds::panel_at(cx, entry.id, local).map(|(kind, bounds)| (kind, bounds, local))
        });
        DropTarget::Window { window: entry.id, over }
    }

    fn refresh_window(&self, id: WindowId, cx: &mut App) {
        if let Some(entry) = self.entry(id) {
            let _ = entry.handle.update(cx, |_, window, _| window.refresh());
        }
    }

    /// Moves the panel from one window to another, at the given point.
    pub(crate) fn dock_into(
        &mut self,
        panel: PanelKind,
        source: WindowId,
        target: WindowId,
        over: Option<(PanelKind, Bounds<Pixels>, Point<Pixels>)>,
        cx: &mut Context<Self>,
    ) {
        let (Some(from), Some(to)) = (self.entry(source).cloned(), self.entry(target).cloned()) else {
            return;
        };
        let _ = from.handle.update(cx, |_, window, cx| {
            from.area.update(cx, |area, cx| Panels::remove_from(panel, area, window, cx));
        });
        let id = Panels::id(panel, cx);
        let _ = to.handle.update(cx, |_, window, cx| {
            to.area.update(cx, |area, cx| {
                area.add_panel_view(Panels::handle(panel, cx), DockPlacement::Center, None, window, cx);
                if let Some((over_kind, bounds, at)) = over
                    && over_kind != panel
                    && let Some(node) = find_group(area, Panels::id(over_kind, cx))
                {
                    let target = match layout::drop_zone(bounds, at) {
                        Some(placement) => InsertTarget::Split {
                            node,
                            placement,
                            size: None,
                        },
                        None => InsertTarget::Tabs {
                            node,
                            ix: None,
                            activate: true,
                        },
                    };
                    area.move_panel(id, target, window, cx);
                }
                area.select_panel(id, window, cx);
            });
            window.activate_window();
        });
        self.close_if_empty(source, cx);
    }

    /// Detaches the panel into a new floating window under the cursor.
    pub(crate) fn tear_off(this: &Entity<Self>, panel: PanelKind, source: WindowId, screen: (i32, i32), cx: &mut App) {
        let Some(from) = this.read(cx).entry(source).cloned() else { return };
        // A floating window with a single panel is already "detached": it is moved.
        if !from.main && area_panels(&from.area.read(cx)).len() == 1 {
            return;
        }
        let scale = win32::scale_factor(from.hwnd);
        let panel_size = PanelBounds::of(cx, panel)
            .map(|(_, bounds)| bounds.size)
            .unwrap_or(size(px(640.), px(420.)));
        let window_size = size(
            panel_size.width.max(px(320.)),
            // Space for the header and for the tab bar.
            panel_size.height.max(px(200.)) + px(64.),
        );
        let origin = point(px(screen.0 as f32 / scale - 60.), px(screen.1 as f32 / scale - 20.));
        let _ = from.handle.update(cx, |_, window, cx| {
            from.area.update(cx, |area, cx| Panels::remove_from(panel, area, window, cx));
        });
        Self::open_window(this, false, Some(Bounds::new(origin, window_size)), WindowContent::Panel(panel), cx);
        this.update(cx, |this, cx| this.close_if_empty(source, cx));
    }

    /// The command palette and the panel drags hide the game;
    /// everything else clips it (see `overlays.rs`).
    pub fn viewport_hidden(window: WindowId, cx: &App) -> bool {
        let this = Self::global(cx).read(cx);
        this.hover.is_some_and(|hover| hover.window == window)
            || (CommandPaletteState::is_open(cx) && this.main_entry().is_some_and(|main| main.id == window))
    }

    // ---- Salvataggio -----------------------------------------------------

    fn snapshot(&self, cx: &App) -> Option<String> {
        let entry_layout = |entry: &WindowEntry| WindowLayout {
            bounds: entry.bounds.map(SavedBounds::from_bounds),
            maximized: entry.maximized,
            dock: entry.area.read(cx).dump(cx),
        };
        let main = entry_layout(self.main_entry()?);
        let floating = self
            .windows
            .iter()
            .filter(|entry| !entry.main && entry.document.is_none() && !area_panels(&entry.area.read(cx)).is_empty())
            .map(entry_layout)
            .collect();
        let file = LayoutFile {
            version: LAYOUT_VERSION,
            main,
            floating,
            documents: self.saved_documents(),
        };
        serde_json::to_string_pretty(&file).ok()
    }

    fn save_if_changed(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.snapshot(cx) else { return };
        if self.last_saved.as_ref() == Some(&text) {
            return;
        }
        match layout::write_layout(&text) {
            Ok(()) => self.last_saved = Some(text),
            Err(err) => eprintln!("cannot save the layout: {err}"),
        }
    }

    pub fn save_now(&mut self, cx: &mut Context<Self>) {
        self.save_if_changed(cx);
    }
}

/// The window inside the work area of the monitor where its center falls.
fn keep_on_screen(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let scale = win32::system_scale_factor();
    let center = bounds.center();
    let Some((left, top, right, bottom)) =
        win32::work_area_near((f32::from(center.x) * scale) as i32, (f32::from(center.y) * scale) as i32)
    else {
        return bounds;
    };
    let logical = |value: i32| px(value as f32 / scale);
    let area = Bounds::new(
        point(logical(left), logical(top)),
        size(logical(right - left), logical(bottom - top)),
    );
    layout::fit_inside(bounds, area)
}

/// The default layout, like Unreal's: viewport in the center with
/// the Output Log below, Outliner and Details on the right.
fn default_layout(cx: &App) -> DockLayout {
    let tabs = |kind: PanelKind| DockLayout::tabs().panel_view(Panels::handle(kind, cx), cx);
    // Like Unreal: Content Browser below the viewport (with the Output Log and
    // the Audio Mixer in tabs next to it), Import Settings next to Details.
    DockLayout::h_split()
        .child(
            DockLayout::v_split()
                .child(tabs(PanelKind::Viewport), None)
                .child(
                    DockLayout::tabs()
                        .panel_view(Panels::handle(PanelKind::ContentBrowser, cx), cx)
                        .panel_view(Panels::handle(PanelKind::OutputLog, cx), cx)
                        .panel_view(Panels::handle(PanelKind::AudioMixer, cx), cx)
                        .panel_view(Panels::handle(PanelKind::Profiler, cx), cx)
                        .active_index(0),
                    Some(px(280.)),
                ),
            None,
        )
        .child(
            DockLayout::v_split()
                .child(tabs(PanelKind::Outliner), Some(px(300.)))
                .child(
                    DockLayout::tabs()
                        .panel_view(Panels::handle(PanelKind::Details, cx), cx)
                        .panel_view(Panels::handle(PanelKind::ImportSettings, cx), cx)
                        .panel_view(Panels::handle(PanelKind::RenderSettings, cx), cx)
                        .panel_view(Panels::handle(PanelKind::Lights, cx), cx)
                        .panel_view(Panels::handle(PanelKind::Particles, cx), cx)
                        .panel_view(Panels::handle(PanelKind::Animation, cx), cx)
                        .active_index(0),
                    None,
                ),
            Some(px(400.)),
        )
}

const PLACEMENTS: [DockPlacement; 4] = [DockPlacement::Center, DockPlacement::Left, DockPlacement::Right, DockPlacement::Bottom];

pub(crate) fn area_panels(area: &DockArea) -> Vec<PanelId> {
    PLACEMENTS
        .iter()
        .filter_map(|placement| area.layout(*placement))
        .flat_map(|tree| tree.panels().collect::<Vec<_>>())
        .collect()
}

fn find_group(area: &DockArea, panel: PanelId) -> Option<gpui_component::dock::NodeId> {
    PLACEMENTS
        .iter()
        .filter_map(|placement| area.layout(*placement))
        .find_map(|tree| tree.find_panel_node(panel))
}

/// A new dock with the editor skin, inside `window`.
pub(crate) fn new_area(id: String, window: &mut Window, cx: &mut App) -> Entity<DockArea> {
    let mut skin = None;
    let area = cx.new(|cx| {
        let inner = DockSkin::new(cx);
        skin = Some(inner.clone());
        DockArea::new(id, Some(DOCK_VERSION), window, cx).with_renderer(std::rc::Rc::new(tabs::OxideDockSkin::new(inner)))
    });
    // As in Unreal: every group always shows its tabs. It must be set
    // after construction: the skin redraws the area.
    if let Some(skin) = skin {
        skin.set_panel_style(PanelStyle::TabBar, cx);
    }
    area
}

/// Removes all the panels from an area (which gets notified).
fn clear_area(area: &Entity<DockArea>, window: &mut Window, cx: &mut App) {
    let panels = area_panels(&area.read(cx));
    for id in panels {
        if let Some(kind) = Panels::kind_of(id, cx) {
            area.update(cx, |area, cx| Panels::remove_from(kind, area, window, cx));
        }
    }
}
