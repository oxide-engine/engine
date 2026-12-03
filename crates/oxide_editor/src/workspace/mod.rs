//! Le finestre dell'editor e il docking fra finestre, in stile Unreal.
//!
//! Dentro una finestra il docking è quello di `gpui-component` (`DockArea`):
//! split ridimensionabili, gruppi di schede, riordino e drop sui bordi con i
//! suoi indicatori, serializzazione dell'albero. Quello che `gpui-component`
//! non fa, e che sta qui:
//!
//! - una scheda trascinata fuori dalla finestra diventa una **finestra
//!   flottante** (una nuova finestra GPUI con il suo `DockArea`);
//! - una scheda trascinata da una finestra all'altra si **riaggancia** nel
//!   pannello sotto il cursore (al centro come scheda, sui bordi come split),
//!   con un indicatore disegnato nella finestra di arrivo;
//! - il layout di tutte le finestre si salva in un file JSON e si ripristina.
//!
//! GPUI cattura il mouse nella finestra dove il trascinamento è iniziato:
//! le altre finestre non ricevono eventi. Per questo il punto di arrivo si
//! calcola con Win32 dalla posizione del cursore sullo schermo.

pub mod documents;
pub mod drawer;
mod layout;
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
    /// Ultima posizione nota, aggiornata quando la finestra si sposta.
    pub bounds: Option<Bounds<Pixels>>,
    pub maximized: bool,
    /// Una finestra che ospita un documento staccato.
    pub document: Option<documents::DocumentId>,
}

/// Una scheda trascinata, finché il mouse non viene rilasciato.
struct TabDrag {
    panel: PanelKind,
    source: WindowId,
}

/// L'indicatore di drop disegnato in una finestra diversa da quella del trascinamento.
#[derive(Clone, Copy, PartialEq)]
pub struct Hover {
    pub window: WindowId,
    pub rect: Bounds<Pixels>,
}

/// Dove si rilascia una scheda.
enum DropTarget {
    /// Sopra la finestra di partenza: ci pensa il dock di `gpui-component`.
    Source,
    Window {
        window: WindowId,
        /// Il pannello sotto il cursore e il punto, in coordinate della finestra.
        over: Option<(PanelKind, Bounds<Pixels>, Point<Pixels>)>,
    },
    /// Fuori da ogni finestra dell'editor: nuova finestra flottante.
    Outside { screen: (i32, i32) },
}

pub struct Workspace {
    windows: Vec<WindowEntry>,
    next_floating: usize,
    drag: Option<TabDrag>,
    hover: Option<Hover>,
    /// Finestre con un menu o un popup aperto, e da quando.
    popups: HashMap<WindowId, Popup>,
    /// La finestra flottante che l'utente sta trascinando per la barra del titolo.
    moving: Option<WindowId>,
    last_saved: Option<String>,
    /// Falso finché la splash di avvio è aperta: le finestre si creano
    /// nascoste e compaiono tutte insieme con [`Workspace::reveal`].
    revealed: bool,
    /// I documenti aperti, nell'ordine della barra (vedi `documents.rs`).
    documents: Vec<documents::Document>,
    /// Il documento mostrato nella finestra principale; `None`: la scena.
    active_document: Option<documents::DocumentId>,
    next_document: documents::DocumentId,
}

/// Un menu o popup aperto in una finestra.
struct Popup {
    since: Instant,
    /// Dove sta, in coordinate della finestra: misurato (menu della barra) o
    /// stimato dalla posizione del mouse (menu di `gpui-component`).
    rect: Option<Bounds<Pixels>>,
    measured: bool,
}

/// Che cosa c'è sopra il viewport di una finestra.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ViewportOverlay {
    None,
    /// Un menu: il gioco resta visibile tranne in questo rettangolo.
    Hole(Bounds<Pixels>),
    /// Qualcosa di grande (palette dei comandi, trascinamento di un pannello,
    /// popup senza posizione nota): la finestra del gioco si nasconde.
    Hide,
}

/// Spazio che si lascia libero per un menu di `gpui-component`, di cui non si
/// conosce la posizione: una fascia verticale attorno al punto del click
/// (quanto a sinistra, quanto a destra). Il menu può aprirsi verso l'alto o
/// verso il basso a seconda dello spazio, quindi la fascia è alta quanto la
/// finestra.
const ESTIMATED_MENU: (f32, f32) = (220., 560.);
/// Altezza di una riga dei menu e larghezza del pulsante che li apre.
const DROPDOWN_ROW: f32 = 27.;
const DROPDOWN_BUTTON: f32 = 80.;

struct GlobalWorkspace(Entity<Workspace>);

impl Global for GlobalWorkspace {}

enum WindowContent {
    Default,
    Saved(DockAreaState),
    Panel(PanelKind),
    Document(documents::DocumentKind),
}

const SAVE_INTERVAL: Duration = Duration::from_secs(1);
/// Quanto si aspetta che il gioco lasci una finestra che sta per chiudersi.
const GUEST_TIMEOUT: Duration = Duration::from_secs(3);

impl Workspace {
    /// Apre le finestre dal layout salvato (o quello predefinito) e restituisce
    /// l'HWND della finestra principale. Con `visible` falso restano nascoste
    /// (dietro la splash) fino a [`Workspace::reveal`]; il gioco si aggancia
    /// comunque alla finestra principale.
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
                popups: HashMap::new(),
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
        // I documenti aperti all'ultima chiusura, dopo le finestre.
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

    /// `None` finché non c'è un progetto aperto (si vede il Project Browser).
    pub fn try_global(cx: &App) -> Option<Entity<Workspace>> {
        cx.try_global::<GlobalWorkspace>().map(|global| global.0.clone())
    }

    /// Mostra le finestre aperte nascoste da `init`: prima le flottanti, poi
    /// la principale, che resta in primo piano. GPUI ricorda posizione e stato
    /// massimizzato chiesti mentre erano nascoste.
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

    /// Le finestre si aprono fuori da `update`: il loro primo disegno legge
    /// il `Workspace`.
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
        // Una finestra staccata vicino al bordo, o salvata su un monitor che
        // non c'è più, deve restare tutta visibile.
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
            // Niente barra di Windows: la testata la disegna l'editor (titlebar.rs).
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

    /// Le finestre aperte, la principale per prima.
    pub fn windows(&self) -> &[WindowEntry] {
        &self.windows
    }

    pub(crate) fn main_entry(&self) -> Option<&WindowEntry> {
        self.windows.iter().find(|entry| entry.main)
    }

    pub fn hover_for(&self, window: WindowId) -> Option<Hover> {
        self.hover.filter(|hover| hover.window == window)
    }

    /// Registra la nuova posizione; `true` se la finestra si è spostata senza
    /// cambiare dimensione (un trascinamento, non un ridimensionamento).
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

    // ---- Pannelli -------------------------------------------------------

    /// La finestra che contiene il pannello, se è aperto.
    pub fn locate(&self, kind: PanelKind, cx: &App) -> Option<WindowEntry> {
        let id = Panels::id(kind, cx);
        self.windows.iter().find(|entry| entry.area.read(cx).panel(id).is_some()).cloned()
    }

    /// Menu Finestra: mostra il pannello se è aperto, altrimenti lo rimette
    /// nella finestra principale.
    /// Porta davanti il pannello, aggiungendolo alla finestra principale se
    /// manca. Rimandato a fine evento: chiamato dal click su un elemento di
    /// una finestra (doppio click nel Content Browser, pulsanti), aggiornarla
    /// subito fallirebbe in silenzio perché è già in aggiornamento.
    pub fn show_panel(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        let this = cx.entity();
        cx.defer(move |cx| this.update(cx, |this, cx| this.show_panel_now(kind, cx)));
    }

    /// Come [`Self::show_panel`], subito: per chi non è dentro un evento di una finestra (control API).
    pub fn show_panel_now(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        // Uno strumento diventato documento: si porta davanti il documento.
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
            });
        });
    }

    /// Stacca il pannello in una finestra flottante al centro della finestra
    /// principale: dal dock se è lì, altrimenti (cassetto, o chiuso) aprendo
    /// una finestra nuova.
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

    /// Rimette il pannello nella finestra principale, in un gruppo nuovo sotto
    /// il viewport (dove Unreal tiene l'Output Log); senza viewport, nel primo
    /// gruppo.
    /// Un layout salvato prima che esistessero Content Browser e Import
    /// Settings li riceve una volta sola; poi, se l'utente li chiude, restano chiusi.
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

    /// Render Settings e Lights, una volta sola, come schede accanto a Details.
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

    /// Audio Mixer, una volta sola, come scheda accanto al Content Browser
    /// (come `add_render_panels_once`).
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

    /// Particles, una volta sola, come scheda accanto a Details.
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

    /// Animation, una volta sola, come scheda accanto a Details.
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

    /// Chiude il pannello, come la X della sua scheda. Una finestra flottante
    /// rimasta vuota si chiude.
    pub fn close_panel(&mut self, kind: PanelKind, cx: &mut Context<Self>) {
        let Some(entry) = self.locate(kind, cx) else { return };
        let _ = entry.handle.update(cx, |_, window, cx| {
            entry.area.update(cx, |area, cx| Panels::remove_from(kind, area, window, cx));
        });
        self.close_if_empty(entry.id, cx);
    }

    /// Chiude le finestre flottanti e rimette il layout predefinito.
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

    /// Chiude una finestra flottante. Prima i suoi pannelli escono dal dock
    /// (il viewport si nasconde); poi, se il gioco è ancora lì dentro, gli si
    /// chiede di spostarsi nella finestra principale e la si distrugge solo
    /// quando l'ha fatto: distruggere il genitore distruggerebbe anche la
    /// finestra del gioco, e Bevy smetterebbe di aggiornarsi.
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

    /// Toglie la finestra dal workspace. `true` se si può distruggere subito;
    /// altrimenti la distruzione è già programmata per quando il gioco se ne
    /// sarà andato.
    fn retire(&mut self, entry: &WindowEntry, cx: &mut Context<Self>) -> bool {
        self.windows.retain(|candidate| candidate.id != entry.id);
        self.popups.remove(&entry.id);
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
        // Il viewport, se è stato agganciato altrove, si ridisegnerà lì e il
        // gioco seguirà quella richiesta, più recente di questa.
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

    /// La X dell'ultima scheda di una finestra flottante chiude la finestra.
    pub fn close_window(&mut self, id: WindowId, cx: &mut Context<Self>) {
        // La finestra di un documento staccato: si chiude il documento.
        if let Some(document) = self.document_of_window(id) {
            self.request_close_document(document, cx);
            return;
        }
        self.close_floating(id, cx);
        self.save_now(cx);
    }

    /// L'utente ha chiuso una finestra flottante dalla sua X. `true` se la
    /// finestra si può chiudere subito.
    pub fn floating_closed_by_user(&mut self, id: WindowId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // La X di un documento staccato chiude il documento.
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

    /// Una finestra flottante rimasta senza pannelli si chiude.
    pub fn close_if_empty(&mut self, id: WindowId, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(id) else { return };
        if entry.main || entry.document.is_some() || !area_panels(&entry.area.read(cx)).is_empty() {
            return;
        }
        self.close_floating(id, cx);
    }

    // ---- Trascinamento fra finestre ------------------------------------

    pub fn on_tab_drag_move(&mut self, source: WindowId, event: &DragMoveEvent<DragPanel>, cx: &mut Context<Self>) {
        let Some(panel) = Panels::kind_of(event.drag(cx).panel(), cx) else {
            return;
        };
        if self.drag.is_none() {
            // Inizio del trascinamento: tutte le finestre si ridisegnano, così
            // il viewport (ovunque sia) si nasconde e lascia vedere gli indicatori.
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

    /// Rilascio del mouse nella finestra `source`, prima che GPUI chiuda il
    /// trascinamento.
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
        // Il dock sta ancora gestendo l'evento: le modifiche alle aree si fanno dopo.
        let workspace = cx.entity();
        cx.defer(move |cx| {
            match target {
                DropTarget::Source => {}
                DropTarget::Window { window, over } => {
                    workspace.update(cx, |this, cx| this.dock_into(panel, source, window, over, cx))
                }
                // Apre una finestra: va fatto fuori da `update`.
                DropTarget::Outside { screen } => Self::tear_off(&workspace, panel, source, screen, cx),
            }
            cx.refresh_windows();
        });
    }

    /// Una finestra si è spostata. Se è flottante e il tasto sinistro è
    /// premuto, l'utente la sta trascinando: come in Unreal, rilasciandola sopra
    /// un'altra finestra dell'editor i suoi pannelli ci si agganciano. (Il dock
    /// non lascia trascinare l'ultima scheda di un'area, quindi per una finestra
    /// con una sola scheda è anche l'unico modo di riportarla indietro.)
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

    /// Una finestra flottante rilasciata sopra un'altra finestra dell'editor:
    /// i suoi pannelli ci si agganciano e lei si chiude. Il primo pannello va
    /// dove indica `over` (il pannello e il punto sotto il cursore), gli altri
    /// accanto a lui come schede.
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

    /// La finestra dell'editor (diversa da `exclude`) sotto il cursore, con il
    /// pannello su cui cadrebbe un drop. Guarda i rettangoli delle finestre
    /// invece di `WindowFromPoint`, perché sotto il cursore c'è proprio la
    /// finestra trascinata.
    fn target_under_cursor(
        &self,
        exclude: WindowId,
        cx: &App,
    ) -> Option<(WindowId, Option<(PanelKind, Bounds<Pixels>, Point<Pixels>)>)> {
        self.target_at(exclude, win32::cursor_position()?, cx)
    }

    /// Come [`Self::target_under_cursor`], per un punto qualsiasi dello schermo
    /// (pixel fisici).
    pub fn target_at(
        &self,
        exclude: WindowId,
        (x, y): (i32, i32),
        cx: &App,
    ) -> Option<(WindowId, Option<(PanelKind, Bounds<Pixels>, Point<Pixels>)>)> {
        // Le flottanti stanno di solito sopra la principale: si guardano per prime.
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

    /// Sposta il pannello da una finestra all'altra, nel punto indicato.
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

    /// Stacca il pannello in una nuova finestra flottante sotto il cursore.
    pub(crate) fn tear_off(this: &Entity<Self>, panel: PanelKind, source: WindowId, screen: (i32, i32), cx: &mut App) {
        let Some(from) = this.read(cx).entry(source).cloned() else { return };
        // Una finestra flottante con un solo pannello è già "staccata": la si sposta.
        if !from.main && area_panels(&from.area.read(cx)).len() == 1 {
            return;
        }
        let scale = win32::scale_factor(from.hwnd);
        let panel_size = PanelBounds::of(cx, panel)
            .map(|(_, bounds)| bounds.size)
            .unwrap_or(size(px(640.), px(420.)));
        let window_size = size(
            panel_size.width.max(px(320.)),
            // Spazio per la testata e per la barra delle schede.
            panel_size.height.max(px(200.)) + px(64.),
        );
        let origin = point(px(screen.0 as f32 / scale - 60.), px(screen.1 as f32 / scale - 20.));
        let _ = from.handle.update(cx, |_, window, cx| {
            from.area.update(cx, |area, cx| Panels::remove_from(panel, area, window, cx));
        });
        Self::open_window(this, false, Some(Bounds::new(origin, window_size)), WindowContent::Panel(panel), cx);
        this.update(cx, |this, cx| this.close_if_empty(source, cx));
    }

    // ---- Menu e popup sopra il viewport ---------------------------------

    /// Un menu o popup si è aperto nella finestra: la finestra di gioco si
    /// nasconde finché non si chiude.
    pub fn note_popup_opened(window: &mut Window, cx: &mut App) {
        let mouse = window.mouse_position();
        let height = window.viewport_size().height;
        let rect = Bounds::new(point(mouse.x - px(ESTIMATED_MENU.0), px(0.)), size(px(ESTIMATED_MENU.0 + ESTIMATED_MENU.1), height));
        Self::note_popup_at(rect, window, cx);
    }

    /// Un menu della barra del viewport, che scende dal pulsante: si sa quante
    /// righe ha, e il gioco si copre solo lì.
    pub fn note_dropdown(rows: usize, width: f32, window: &mut Window, cx: &mut App) {
        let mouse = window.mouse_position();
        let size = size(px(width + DROPDOWN_BUTTON), px(rows as f32 * DROPDOWN_ROW + 24.));
        let right = (window.viewport_size().width - size.width).max(px(0.));
        let rect = Bounds::new(point((mouse.x - px(DROPDOWN_BUTTON)).clamp(px(0.), right), mouse.y), size);
        Self::note_popup_at(rect, window, cx);
    }

    fn note_popup_at(rect: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let id = window.window_handle().window_id();
        Self::global(cx).update(cx, |this, _| {
            this.popups.insert(id, Popup { since: Instant::now(), rect: Some(rect), measured: false });
        });
        window.refresh();
    }

    /// Il menu della barra si misura mentre si disegna: il buco nel gioco è
    /// esattamente il menu. Ridisegna la finestra se il rettangolo cambia.
    pub fn note_popup_bounds(window: &mut Window, bounds: Bounds<Pixels>, cx: &mut App) {
        let id = window.window_handle().window_id();
        let changed = Self::global(cx).update(cx, |this, _| {
            let popup = this.popups.entry(id).or_insert(Popup { since: Instant::now(), rect: None, measured: true });
            let changed = popup.rect != Some(bounds) || !popup.measured;
            popup.rect = Some(bounds);
            popup.measured = true;
            changed
        });
        if changed {
            window.refresh();
        }
    }

    pub fn popup_closed(&mut self, id: WindowId, cx: &mut Context<Self>) {
        if self.popups.remove(&id).is_some() {
            self.refresh_window(id, cx);
        }
    }

    /// Un click in una finestra con un popup aperto lo chiude (lo fanno i
    /// menu di `gpui-component`); il click che l'ha aperto non conta.
    pub fn on_mouse_down(&mut self, id: WindowId, cx: &mut Context<Self>) {
        if self.popups.get(&id).is_some_and(|popup| popup.since.elapsed() > Duration::from_millis(150)) {
            // Il menu sta gestendo questo click: si ridisegna dopo.
            let workspace = cx.entity();
            cx.defer(move |cx| workspace.update(cx, |this, cx| this.popup_closed(id, cx)));
        }
    }

    /// Che cosa copre il viewport della finestra. Un menu lascia il gioco
    /// visibile attorno a sé; la palette dei comandi e i trascinamenti dei
    /// pannelli lo nascondono.
    pub fn viewport_overlay(window: WindowId, cx: &App) -> ViewportOverlay {
        let this = Self::global(cx).read(cx);
        let big = this.hover.is_some_and(|hover| hover.window == window)
            // La palette dei comandi copre la finestra principale.
            || (CommandPaletteState::is_open(cx) && this.main_entry().is_some_and(|main| main.id == window));
        if big {
            return ViewportOverlay::Hide;
        }
        match this.popups.get(&window) {
            None => ViewportOverlay::None,
            Some(Popup { rect: Some(rect), .. }) => ViewportOverlay::Hole(*rect),
            Some(_) => ViewportOverlay::Hide,
        }
    }

    pub fn overlay_blocks_viewport(window: WindowId, cx: &App) -> bool {
        Self::viewport_overlay(window, cx) == ViewportOverlay::Hide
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

/// La finestra dentro l'area di lavoro del monitor su cui cade il suo centro.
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

/// Il layout predefinito, come quello di Unreal: viewport al centro con
/// l'Output Log sotto, Outliner e Details a destra.
fn default_layout(cx: &App) -> DockLayout {
    let tabs = |kind: PanelKind| DockLayout::tabs().panel_view(Panels::handle(kind, cx), cx);
    // Come Unreal: Content Browser sotto il viewport (con l'Output Log e
    // l'Audio Mixer in schede accanto), Import Settings accanto a Details.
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

/// Un dock nuovo con la skin dell'editor, dentro `window`.
pub(crate) fn new_area(id: String, window: &mut Window, cx: &mut App) -> Entity<DockArea> {
    let mut skin = None;
    let area = cx.new(|cx| {
        let inner = DockSkin::new(cx);
        skin = Some(inner.clone());
        DockArea::new(id, Some(DOCK_VERSION), window, cx).with_renderer(std::rc::Rc::new(tabs::OxideDockSkin::new(inner)))
    });
    // Come in Unreal: ogni gruppo mostra sempre le sue schede. Va impostato
    // dopo la costruzione: la skin ridisegna l'area.
    if let Some(skin) = skin {
        skin.set_panel_style(PanelStyle::TabBar, cx);
    }
    area
}

/// Toglie tutti i pannelli da un'area (che glielo notifica).
fn clear_area(area: &Entity<DockArea>, window: &mut Window, cx: &mut App) {
    let panels = area_panels(&area.read(cx));
    for id in panels {
        if let Some(kind) = Panels::kind_of(id, cx) {
            area.update(cx, |area, cx| Panels::remove_from(kind, area, window, cx));
        }
    }
}
