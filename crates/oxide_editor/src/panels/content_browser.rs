//! Content Browser, in stile Unreal: l'albero delle cartelle di `Content` a
//! sinistra, la griglia degli asset a destra con le miniature, una ricerca
//! (che con un testo guarda anche nelle sottocartelle) e il filtro per tipo.
//!
//! I dati vengono dal database degli asset di `oxide_project` tenuto da
//! [`ProjectState`]; le miniature le generano i thread di lavoro di
//! [`crate::thumbnails`]. Un asset si trascina nel viewport per metterlo
//! nella scena; un click lo mostra in Import Settings.

use super::outliner::{INDENT, tree_guides};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::i18n::{tr, trf};
use crate::toasts::Toast;
use crate::project::{self, ProjectState};
use crate::session::Session;
use crate::thumbnails::Thumbnails;
use crate::ui;
use gpui::{
    AnyElement, App, Context, DispatchPhase, Entity, FocusHandle, Focusable as _, MouseButton, MouseDownEvent, ObjectFit, Pixels,
    Point, Render, ScrollEvent, ScrollHandle, SharedString, Subscription, Window, WindowId, anchored, canvas, deferred, div, img, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::dock::BasePanel;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use oxide_project::AssetKind;
use std::collections::HashSet;
use std::path::PathBuf;

/// Un asset trascinato dal Content Browser.
#[derive(Clone)]
pub struct DraggedAsset {
    pub path: String,
    pub kind: AssetKind,
    pub label: SharedString,
}

/// Un asset è in trascinamento: il viewport mostra dove rilasciarlo. GPUI
/// non dice che cosa si trascina, quindi lo segna l'inizio del trascinamento.
static ASSET_DRAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `true` se il trascinamento in corso è un asset del Content Browser.
pub fn asset_drag_active(cx: &gpui::App) -> bool {
    if !cx.has_active_drag() {
        ASSET_DRAG.store(false, std::sync::atomic::Ordering::Relaxed);
        return false;
    }
    ASSET_DRAG.load(std::sync::atomic::Ordering::Relaxed)
}

struct DragPreview {
    label: SharedString,
    thumbnail: Option<PathBuf>,
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(3.))
            .bg(rgb(ui::SELECTED))
            .text_sm()
            .text_color(rgb(0xffffff))
            .children(self.thumbnail.clone().map(|path| img(path).size(px(28.)).object_fit(ObjectFit::Contain)))
            .child(self.label.clone())
    }
}

/// The thumbnail sizes the slider and Ctrl+mouse wheel step through, in
/// pixels. 0 is the list view.
pub const THUMBNAIL_SIZES: [u32; 14] = [0, 48, 56, 64, 72, 80, 88, 96, 112, 128, 144, 160, 192, 224];
pub const DEFAULT_THUMBNAIL_SIZE: u32 = 88;
/// The list view: row height and column widths.
const LIST_ROW_HEIGHT: f32 = 26.;
const LIST_KIND_WIDTH: f32 = 150.;
const LIST_FOLDER_WIDTH: f32 = 200.;
const LIST_SIZE_WIDTH: f32 = 72.;
/// Pixels of a precise scroll (a touchpad) that make one Ctrl+wheel step.
const WHEEL_PIXELS: f32 = 50.;

/// The allowed size nearest to `size`.
pub fn snap_thumbnail_size(size: u32) -> u32 {
    THUMBNAIL_SIZES.into_iter().min_by_key(|allowed| allowed.abs_diff(size)).unwrap_or(DEFAULT_THUMBNAIL_SIZE)
}

/// The thumbnail size the Content Browser shows (0: the list view).
pub fn thumbnail_size(cx: &App) -> u32 {
    crate::settings::Settings::global(cx).content_thumbnail_size
}

/// Shows thumbnails of this size (0: the list view), remembered in the preferences.
pub fn set_thumbnail_size(size: u32, cx: &mut App) {
    crate::settings::update(cx, |settings| settings.content_thumbnail_size = snap_thumbnail_size(size));
}

/// Bigger (positive) or smaller thumbnails, by steps of the slider; below
/// the smallest tiles comes the list view.
pub fn step_thumbnail_size(steps: i32, cx: &mut App) {
    let index = size_index(thumbnail_size(cx)) as i32;
    let next = (index + steps).clamp(0, THUMBNAIL_SIZES.len() as i32 - 1) as usize;
    set_thumbnail_size(THUMBNAIL_SIZES[next], cx);
}

fn size_index(size: u32) -> usize {
    THUMBNAIL_SIZES.iter().position(|allowed| *allowed == snap_thumbnail_size(size)).unwrap_or(0)
}

/// A size on disk, short: `512 B`, `14.2 KB`, `3.1 MB`.
fn file_size(bytes: u64) -> String {
    const KB: f64 = 1024.;
    let value = bytes as f64;
    if value < KB {
        format!("{bytes} B")
    } else if value < KB * KB {
        format!("{:.1} KB", value / KB)
    } else if value < KB * KB * KB {
        format!("{:.1} MB", value / (KB * KB))
    } else {
        format!("{:.2} GB", value / (KB * KB * KB))
    }
}

thread_local! {
    /// Ctrl+wheel scroll not yet turned into a size step (touchpads scroll
    /// by a few pixels at a time).
    static WHEEL: std::cell::Cell<f32> = const { std::cell::Cell::new(0.) };
}

/// Ctrl+mouse wheel over the assets changes the thumbnail size instead of
/// scrolling: it listens before the scrolling list does.
fn zoom_listener() -> AnyElement {
    canvas(
        |bounds, _, _| bounds,
        |bounds, _, window, _| {
            window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture || !event.modifiers.control || !bounds.contains(&event.position) {
                    return;
                }
                cx.stop_propagation();
                // One step per wheel notch, whatever lines a notch scrolls.
                let delta = match event.delta {
                    gpui::ScrollDelta::Lines(lines) => lines.y / crate::win32::wheel_scroll_lines(),
                    gpui::ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / WHEEL_PIXELS,
                };
                let total = WHEEL.with(|wheel| wheel.get()) + delta;
                let steps = total.trunc();
                WHEEL.with(|wheel| wheel.set(total - steps));
                if steps != 0. {
                    step_thumbnail_size(steps as i32, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

pub struct ContentBrowserPanel {
    focus: FocusHandle,
    search: Option<(Entity<InputState>, Subscription)>,
    inputs_window: Option<WindowId>,
    /// Menu contestuale aperto: dove, e su quale asset (nessuno: lo sfondo).
    menu: Option<(Point<Pixels>, Option<String>)>,
    /// Rinomina in corso: l'asset e la casella.
    renaming: Option<(String, Entity<InputState>, Subscription)>,
    /// Le cartelle aperte nell'albero.
    expanded: HashSet<String>,
    /// L'ultima cartella mostrata: quando cambia l'albero si apre fin lì.
    shown_folder: Option<String>,
    /// La cartella selezionata nella griglia, con un click solo.
    selected_folder: Option<String>,
    tree_scroll: ScrollHandle,
    grid_scroll: ScrollHandle,
    /// L'ultimo "Show in Content Browser" a cui si è già scorso.
    revealed: u64,
    /// The thumbnail size slider under the assets.
    size_slider: Option<(Entity<SliderState>, Subscription)>,
}

/// Una riga dell'albero delle cartelle.
#[derive(Debug, PartialEq)]
struct FolderRow {
    path: String,
    depth: usize,
    has_children: bool,
    open: bool,
    is_last: bool,
    guides: Vec<bool>,
}

/// L'albero delle cartelle, senza ciò che sta in quelle chiuse. `folders`
/// comincia dalla radice ("").
fn folder_rows(folders: &[String], expanded: &HashSet<String>) -> Vec<FolderRow> {
    fn add(path: &str, depth: usize, is_last: bool, guides: Vec<bool>, folders: &[String], expanded: &HashSet<String>, out: &mut Vec<FolderRow>) {
        let mut children: Vec<&String> = folders.iter().filter(|folder| project::parent_folder(folder) == Some(path)).collect();
        children.sort_by_key(|folder| folder.to_lowercase());
        let open = !children.is_empty() && expanded.contains(path);
        out.push(FolderRow { path: path.to_owned(), depth, has_children: !children.is_empty(), open, is_last, guides: guides.clone() });
        if open {
            let mut below = guides;
            if depth >= 1 {
                below.push(!is_last);
            }
            let count = children.len();
            for (index, child) in children.into_iter().enumerate() {
                add(child, depth + 1, index + 1 == count, below.clone(), folders, expanded, out);
            }
        }
    }
    let mut out = Vec::new();
    if !folders.is_empty() {
        add("", 0, true, Vec::new(), folders, expanded, &mut out);
    }
    out
}

/// Che cosa fa una voce del menu contestuale.
type MenuAction = fn(&mut ContentBrowserPanel, String, &mut Window, &mut Context<ContentBrowserPanel>);

impl ContentBrowserPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = ProjectState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            search: None,
            inputs_window: None,
            menu: None,
            renaming: None,
            expanded: HashSet::from([String::new()]),
            shown_folder: None,
            selected_folder: None,
            tree_scroll: ScrollHandle::new(),
            grid_scroll: ScrollHandle::new(),
            revealed: 0,
            size_slider: None,
        }
    }

    /// The thumbnail size slider; it follows the size when Ctrl+wheel or the
    /// control API change it.
    fn ensure_size_slider(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<SliderState> {
        let index = size_index(thumbnail_size(cx)) as f32;
        if self.size_slider.is_none() {
            let slider = cx.new(|_| SliderState::new().min(0.).max((THUMBNAIL_SIZES.len() - 1) as f32).step(1.).default_value(index));
            let subscription = cx.subscribe(&slider, |_, _, event: &SliderEvent, cx| {
                if let SliderEvent::Change(value) = event {
                    let index = (value.start().round().max(0.) as usize).min(THUMBNAIL_SIZES.len() - 1);
                    if THUMBNAIL_SIZES[index] != thumbnail_size(cx) {
                        set_thumbnail_size(THUMBNAIL_SIZES[index], cx);
                    }
                }
            });
            self.size_slider = Some((slider, subscription));
        }
        let slider = self.size_slider.as_ref().map(|(slider, _)| slider.clone()).expect("created above");
        if slider.read(cx).value().start() != index {
            slider.update(cx, |slider, cx| slider.set_value(index, window, cx));
        }
        slider
    }

    fn ensure_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        let window_id = window.window_handle().window_id();
        if self.inputs_window != Some(window_id) {
            self.inputs_window = Some(window_id);
            self.search = None;
            self.renaming = None;
            self.size_slider = None;
        }
        if self.search.is_none() {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_placeholder(tr("Search assets…"), window, cx);
                input
            });
            let subscription = cx.subscribe(&input, |_, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    ProjectState::global(cx).update(cx, |state, cx| {
                        if state.search != text {
                            state.search = text;
                            cx.notify();
                        }
                    });
                }
            });
            self.search = Some((input, subscription));
        }
        let input = self.search.as_ref().map(|(input, _)| input.clone()).expect("created above");
        // Il testo può essere cambiato da fuori (control API).
        let wanted = ProjectState::global(cx).read(cx).search.clone();
        if input.read(cx).value().as_ref() != wanted && !input.focus_handle(cx).is_focused(window) {
            input.update(cx, |input, cx| input.set_value(wanted, window, cx));
        }
        input
    }

    fn open_menu(&mut self, position: Point<Pixels>, asset: Option<String>, cx: &mut Context<Self>) {
        if let Some(path) = &asset {
            let path = path.clone();
            ProjectState::global(cx).update(cx, |state, cx| {
                state.selected = Some(path);
                cx.notify();
            });
        }
        self.menu = Some((position, asset));
        cx.notify();
    }

    /// Il nome si cambia nel riquadro dell'asset.
    fn start_rename(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let stem = crate::asset_actions::split_extension(project::file_name(&path)).0.to_owned();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(stem, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
            input
        });
        let subscription = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
                && let Some((path, ..)) = this.renaming.take()
            {
                let name = input.read(cx).value().to_string();
                cx.defer(move |cx| {
                    let renamed = crate::asset_actions::rename(&path, &name, cx);
                    crate::asset_actions::report(renamed, tr("Cannot rename the asset"), cx);
                });
                cx.notify();
            }
        });
        self.renaming = Some((path, input, subscription));
        cx.notify();
    }

    fn render_menu(&self, position: Point<Pixels>, asset: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        const OPEN: (&str, &str, MenuAction) = ("open", "Open", |_, path, _, cx| crate::asset_actions::open_asset(&path, cx));
        const INSTANCE: (&str, &str, MenuAction) = ("material-instance", "Create Material Instance", |_, path, _, cx| {
            cx.defer(move |cx| {
                let created = crate::asset_actions::create_instance(&path, cx);
                crate::asset_actions::report(created, tr("Cannot create the asset"), cx);
            })
        });
        const PLACE: (&str, &str, MenuAction) = ("create", "Add to Level", |_, path, _, cx| {
            Session::global(cx).update(cx, |session, cx| session.spawn_asset(path, Some([0.5, 0.5]), None, cx))
        });
        const START: (&str, &str, MenuAction) = ("startup", "Set as Start Level", |_, path, _, cx| {
            let set = ProjectState::global(cx).update(cx, |state, cx| state.set_start_level(Some(path.clone()), cx));
            match set {
                Ok(()) => Toast::success(tr("Start level set"))
                    .text(trf("The game opens with {name} when it runs on its own and when it is packaged.", &[("name", &project::file_name(&path))]))
                    .show(cx),
                Err(error) => Toast::error(tr("Cannot set the start level")).text(format!("{error:#}")).show(cx),
            };
        });
        const RENAME: (&str, &str, MenuAction) = ("rename", "Rename", |this, path, window, cx| this.start_rename(path, window, cx));
        const DUPLICATE: (&str, &str, MenuAction) = ("duplicate", "Duplicate", |_, path, _, cx| {
            cx.defer(move |cx| {
                let copied = crate::asset_actions::duplicate(&path, cx);
                crate::asset_actions::report(copied, tr("Cannot duplicate the asset"), cx);
            })
        });
        const REIMPORT: (&str, &str, MenuAction) = ("restart", "Reimport", |_, path, _, cx| {
            ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx))
        });
        const EXPLORER: (&str, &str, MenuAction) = ("folder", "Show in Explorer", |_, path, _, cx| {
            if let Some(open) = &ProjectState::global(cx).read(cx).current {
                cx.reveal_path(&open.content_dir().join(path));
            }
        });
        const DELETE: (&str, &str, MenuAction) = ("trash", "Delete", |_, path, window, cx| crate::asset_actions::ask_delete(path, window, cx));
        const CREATE: (&str, &str, MenuAction) = ("create", "Create…", |_, _, _, cx| crate::create_asset::open(None, cx));
        const REFERENCES: (&str, &str, MenuAction) = ("references", "Show References", |_, path, _, cx| {
            super::reference_viewer::show_references(crate::references::RefNode::asset(path), cx)
        });
        const IMPORT: (&str, &str, MenuAction) = ("restart", "Import", |_, _, _, cx| {
            ProjectState::global(cx).update(cx, |state, cx| state.import_all(tr("Import button").to_string(), cx))
        });
        let groups: Vec<Vec<(&str, &str, MenuAction)>> = match asset.as_deref().map(AssetKind::from_path) {
            None => vec![vec![CREATE], vec![IMPORT, EXPLORER]],
            Some(kind) => {
                let mut first = vec![OPEN];
                match kind {
                    Some(AssetKind::Material | AssetKind::MaterialInstance) => first.push(INSTANCE),
                    Some(AssetKind::Gltf | AssetKind::Audio | AssetKind::Ui | AssetKind::Effect | AssetKind::Splat) => first.push(PLACE),
                    Some(AssetKind::Scene) if ProjectState::global(cx).read(cx).start_level() != asset.as_deref() => first.push(START),
                    _ => {}
                }
                let mut tools = vec![EXPLORER];
                if matches!(kind, Some(AssetKind::Gltf | AssetKind::Texture | AssetKind::HdrTexture | AssetKind::Audio | AssetKind::Splat)) {
                    tools.insert(0, REIMPORT);
                }
                vec![first, vec![REFERENCES], vec![RENAME, DUPLICATE], tools, vec![DELETE]]
            }
        };
        let path = asset.unwrap_or_else(|| ProjectState::global(cx).read(cx).folder.clone());
        let mut list = div()
            .id("content-menu")
            .occlude()
            .min_w(px(200.))
            .py_1()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(4.))
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));
        for (index, group) in groups.into_iter().enumerate() {
            if index > 0 {
                list = list.child(div().my_1().h(px(1.)).bg(rgb(0x3a3a3a)));
            }
            for (icon, label, run) in group {
                let path = path.clone();
                let danger = icon == "trash";
                let color = if danger { ui::ERROR } else { ui::TEXT };
                list = list.child(
                    div()
                        .id(label)
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py(px(4.))
                        .cursor_pointer()
                        .text_color(rgb(color))
                        .hover(|this| this.bg(rgb(if danger { 0x5a2626 } else { ui::SELECTED })).text_color(rgb(0xffffff)))
                        .child(crate::icons::icon(icon, color, 13.))
                        .child(tr(label))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.menu = None;
                            cx.notify();
                            run(this, path.clone(), window, cx);
                        })),
                );
            }
        }
        deferred(anchored().position(position).snap_to_window_with_margin(px(6.)).child(list)).into_any_element()
    }

    fn toolbar(&self, search: &Entity<InputState>, cx: &mut Context<Self>) -> impl IntoElement {
        let state = ProjectState::global(cx);
        let (busy, kind_filter, count, pending, has_project, in_level_only) = {
            let s = state.read(cx);
            let count = s.current.as_ref().map_or(0, |open| open.db.assets.len());
            (s.busy.clone(), s.kind_filter.clone(), count, s.thumbnails.pending(), s.current.is_some(), s.in_level_only)
        };
        // Un clic sceglie un tipo; Ctrl+clic ne aggiunge o ne toglie uno, come in Unreal.
        let filter_button = |id: &'static str, label: &'static str, kind: Option<AssetKind>| {
            let state = state.clone();
            let icon = kind.map_or("content-browser", kind_icon_name);
            let active = match kind {
                Some(kind) => kind_filter.contains(&kind),
                None => kind_filter.is_empty(),
            };
            let hint = if kind.is_some() { tr("Ctrl+click to show more than one type") } else { tr("Show every type") };
            ui::icon_button(id, icon, Some(tr(label)), active, move |event, _, cx| {
                let add = event.modifiers().control;
                state.update(cx, |state, cx| {
                    toggle_kind(&mut state.kind_filter, kind, add);
                    cx.notify();
                })
            })
            .tooltip(ui::tooltip(hint))
        };
        let status: String = match (&busy, pending) {
            (Some((reason, _)), _) => trf("Importing… ({reason})", &[("reason", reason)]),
            (None, 0) => trf("{count} assets", &[("count", &count)]),
            (None, pending) => trf("{count} assets · {pending} thumbnails", &[("count", &count), ("pending", &pending)]),
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .bg(rgb(ui::HEADER_BG))
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(
                div()
                    .id("content-create")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py(px(3.))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffffff))
                    .bg(rgb(crate::create_asset::GREEN))
                    .hover(|this| this.bg(rgb(0x3aa75d)))
                    .child(crate::icons::icon("create", 0xffffff, 12.))
                    .child(tr("Create"))
                    .tooltip(ui::tooltip(tr("Create a new asset in this folder")))
                    .on_click(|_, _, cx| crate::create_asset::open(None, cx))
                    .when(!has_project, |this| this.opacity(0.5)),
            )
            .child({
                let state = state.clone();
                ui::icon_button("content-import", "restart", Some(tr("Import")), false, move |_, _, cx| {
                    state.update(cx, |state, cx| state.import_all(tr("Import button").to_string(), cx))
                })
                .when(!has_project || busy.is_some(), |this| this.opacity(0.5))
            })
            .child(div().w(px(220.)).child(Input::new(search).xsmall()))
            .child(
                ui::icon_button("content-find-in-project", "find-in-project", None, false, |_, _, cx| crate::panels::find_in_project::show(None, cx))
                    .tooltip(ui::tooltip(tr("Find in Project: search names, folders and content (Ctrl+Shift+F)"))),
            )
            .child(filter_button("filter-all", "All", None))
            .child(filter_button("filter-scene", "Scenes", Some(AssetKind::Scene)))
            .child(filter_button("filter-gltf", "glTF", Some(AssetKind::Gltf)))
            .child(filter_button("filter-material", "Materials", Some(AssetKind::Material)))
            .child(filter_button("filter-texture", "Textures", Some(AssetKind::Texture)))
            .child(filter_button("filter-hdr", "HDR", Some(AssetKind::HdrTexture)))
            .child(filter_button("filter-shader", "Shaders", Some(AssetKind::Shader)))
            .child(filter_button("filter-audio", "Audio", Some(AssetKind::Audio)))
            .child(filter_button("filter-effect", "Effects", Some(AssetKind::Effect)))
            .child(filter_button("filter-splat", "Splats", Some(AssetKind::Splat)))
            .child(filter_button("filter-ui", "UI", Some(AssetKind::Ui)))
            .child(filter_button("filter-animation", "Animation", Some(AssetKind::AnimGraph)))
            .child(filter_button("filter-buffer", "Buffers", Some(AssetKind::Buffer)))
            .child({
                let state = state.clone();
                ui::icon_button("filter-in-level", "level-settings", Some(tr("In This Level")), in_level_only, move |_, _, cx| {
                    state.update(cx, |state, cx| {
                        state.in_level_only = !state.in_level_only;
                        cx.notify();
                    })
                })
                .tooltip(ui::tooltip(tr("Only the scripts that run in the open level: systems, its patches and the scripts of its objects")))
            })
            .child(div().flex_1())
            .child(div().text_xs().text_color(rgb(if busy.is_some() { ui::WARN } else { ui::TEXT_DIM })).child(status))
    }

    /// Cambiata la cartella, l'albero si apre fin lì e la griglia torna in cima.
    fn follow_folder(&mut self, rows_changed: &str) {
        if self.shown_folder.as_deref() == Some(rows_changed) {
            return;
        }
        let mut path = rows_changed;
        while let Some(parent) = project::parent_folder(path) {
            self.expanded.insert(parent.to_owned());
            path = parent;
        }
        self.shown_folder = Some(rows_changed.to_owned());
        self.selected_folder = None;
        self.grid_scroll.set_offset(Point::default());
    }

    fn folder_tree(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = ProjectState::global(cx);
        let (folders, current) = {
            let s = state.read(cx);
            (s.current.as_ref().map(|open| open.folders()).unwrap_or_default(), s.folder.clone())
        };
        self.follow_folder(&current);
        let rows: Vec<AnyElement> = folder_rows(&folders, &self.expanded)
            .into_iter()
            .enumerate()
            .map(|(index, row)| {
                let label = if row.path.is_empty() { tr("Content").to_string() } else { project::file_name(&row.path).to_owned() };
                let selected = row.path == current;
                let open = row.open || (selected && !row.has_children);
                let (folder, toggled) = (row.path.clone(), row.path.clone());
                div()
                    .id(("content-folder", index))
                    .relative()
                    .flex()
                    .items_center()
                    .min_h(px(22.))
                    .pl(px(6. + row.depth as f32 * INDENT))
                    .pr_3()
                    .text_sm()
                    .cursor_pointer()
                    .when(selected, |this| this.bg(rgb(ui::SELECTED)).text_color(rgb(0xffffff)))
                    .when(!selected, |this| this.hover(|this| this.bg(rgb(ui::ROW_HOVER))))
                    .children(tree_guides(row.depth, row.has_children, row.is_last, &row.guides))
                    .child(
                        div()
                            .id(("content-folder-toggle", index))
                            .w(px(INDENT))
                            .flex_none()
                            .text_xs()
                            .text_color(rgb(if selected { 0xffffff } else { ui::TEXT_DIM }))
                            .when(row.has_children, |toggle| {
                                toggle.child(if row.open { "▼" } else { "▶" }).on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_folder(&toggled, cx);
                                }))
                            }),
                    )
                    .child(div().mr(px(6.)).flex_none().child(crate::icons::icon(if open { "folder-open" } else { "folder" }, FOLDER_COLOR, 14.)))
                    .child(div().flex_1().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(label))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        if event.click_count() >= 2 {
                            this.toggle_folder(&folder, cx);
                        } else {
                            open_folder(&folder, cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        div().size_full().flex().flex_col().child(ui::scroll_column("content-folders", &self.tree_scroll, |this| this.py_1().children(rows)))
    }

    fn toggle_folder(&mut self, folder: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(folder) {
            self.expanded.insert(folder.to_owned());
        }
        cx.notify();
    }

    fn grid(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let state = ProjectState::global(cx);
        let now_playing = crate::audio_preview::now_playing().map(|now| now.path);
        if now_playing.is_some() {
            // Ridisegna quando l'anteprima finisce da sola.
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_millis(250)).await;
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
        let content_dir = ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir());
        // What each `.ox` file does in the open level (badges, "In This Level").
        let level_uses = crate::level_scripts::level_uses(cx);
        let in_level: std::collections::HashSet<String> =
            level_uses.iter().filter(|(_, (use_, _))| *use_ != crate::level_scripts::Use::NotUsed).map(|(path, _)| path.clone()).collect();
        if state.read(cx).in_level_paths != in_level {
            state.update(cx, |state, _| state.in_level_paths = in_level);
        }
        let (has_project, folder, searching, subfolders, records, selected) = {
            let s = state.read(cx);
            let Some(open) = &s.current else {
                return div()
                    .p_4()
                    .text_sm()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(tr("No project open: use File › Open Project."))
                    .into_any_element();
            };
            let searching = s.filtering();
            let subfolders = if searching { Vec::new() } else { open.subfolders(&s.folder) };
            (true, s.folder.clone(), searching, subfolders, s.visible_assets(), s.selected.clone())
        };
        let size = thumbnail_size(cx);
        let list = size == 0;
        let thumb = size as f32;
        let tile_width = thumb + 16.;
        let picture_size = if list { 20. } else { thumb };
        // Le miniature si chiedono tutte in un passo: quelle mancanti vanno in coda.
        let thumbnails: Vec<Option<PathBuf>> =
            state.update(cx, |state, _| records.iter().map(|record| state.thumbnail(&record.path)).collect());

        let renaming = self.renaming.as_ref().map(|(path, input, _)| (path.clone(), input.clone()));
        let start_level = state.read(cx).start_level().map(str::to_owned);
        // Con il menu aperto il tooltip di un riquadro lo coprirebbe.
        let menu_open = self.menu.is_some();

        // Tutti i riquadri, in ordine: si può scorrere fino a uno di loro.
        let mut tiles: Vec<AnyElement> = Vec::new();
        if let Some(parent) = project::parent_folder(&folder).filter(|_| !searching && has_project) {
            let name = if parent.is_empty() { tr("Content").to_string() } else { project::file_name(parent).to_owned() };
            let tip = trf("Double-click to go back to {name}", &[("name", &name)]);
            let tile = FolderTile { id: "content-up".into(), icon: "folder-up", label: "..".into(), folder: parent.to_owned() };
            tiles.push(self.folder_tile(tile, list, thumb, cx).tooltip(ui::tooltip(tip)).into_any_element());
        }
        for (index, subfolder) in subfolders.into_iter().enumerate() {
            let label: SharedString = project::file_name(&subfolder).to_owned().into();
            let tile = FolderTile { id: ("content-subfolder", index).into(), icon: "folder", label, folder: subfolder };
            tiles.push(self.folder_tile(tile, list, thumb, cx).into_any_element());
        }
        // "Show in Content Browser": si scorre all'asset, che lampeggia.
        let reveal = state.read(cx).revealed.clone();
        if let Some((path, serial)) = &reveal
            && *serial != self.revealed
            && let Some(position) = records.iter().position(|record| record.path == *path)
        {
            self.revealed = *serial;
            self.grid_scroll.scroll_to_item(tiles.len() + position);
        }
        for (index, (record, thumbnail)) in records.iter().zip(thumbnails).enumerate() {
            let path = record.path.clone();
            let name: SharedString = project::file_name(&record.path).to_owned().into();
            let is_selected = selected.as_deref() == Some(record.path.as_str());
            let kind = record.kind;
            let drag = DraggedAsset { path: path.clone(), kind, label: name.clone() };
            let preview_thumb = thumbnail.clone();
            let state = state.clone();
            // Gli effetti sotto il mouse fanno girare la loro animazione.
            let animated = if kind == AssetKind::Effect { crate::thumbnail_view::frame(&record.path, window, cx) } else { None };
            let picture: AnyElement = match (animated, thumbnail) {
                (Some(frame), _) => img(frame).size(px(picture_size)).object_fit(ObjectFit::Contain).into_any_element(),
                (None, Some(file)) => img(file).size(px(picture_size)).object_fit(ObjectFit::Contain).into_any_element(),
                (None, None) if list => crate::icons::icon(kind_icon_name(kind), kind_color(kind), 16.).into_any_element(),
                (None, None) => kind_icon(kind, Thumbnails::supports(kind), thumb).into_any_element(),
            };
            let hover_path = path.clone();
            // Sounds play from the tile, with no game connected.
            let source = content_dir.as_ref().map(|dir| dir.join(&record.path));
            let previewing = now_playing.as_deref() == Some(record.path.as_str());
            let preview_button = (kind == AssetKind::Audio).then(|| {
                let path = path.clone();
                let source = source.clone();
                let side = if list { 18. } else { 22. };
                div()
                    .id(("content-preview", index))
                    .when(!list, |button| button.absolute().bottom(px(4.)).right(px(4.)))
                    .flex_none()
                    .size(px(side))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .text_xs()
                    .bg(rgb(if previewing { ui::ACCENT } else { 0x3a3a3a }))
                    .hover(|b| b.bg(rgb(ui::ACCENT)))
                    .child(crate::icons::icon(if previewing { "stop" } else { "play" }, 0xffffff, side / 2.))
                    .on_click(move |event, _, cx| {
                        cx.stop_propagation();
                        // A double click on the button does not start and stop the sound.
                        if event.click_count() == 1
                            && let Some(source) = source.clone()
                        {
                            crate::audio_preview::toggle(&path, source);
                        }
                    })
            });
            let flash = reveal.as_ref().filter(|(revealed, _)| *revealed == path).map(|(_, serial)| flash(*serial));
            // The level the game starts with.
            let start_badge = (start_level.as_deref() == Some(path.as_str())).then(|| {
                let side = if list { 16. } else { 20. };
                div()
                    .id(("content-start-level", index))
                    .when(!list, |badge| badge.absolute().top(px(4.)).left(px(4.)))
                    .flex_none()
                    .size(px(side))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(rgb(ui::ACCENT))
                    .child(crate::icons::icon("startup", 0xffffff, side * 0.6))
                    .tooltip(ui::tooltip(tr("Start level: the game opens here when it runs on its own or packaged")))
            });
            // A script: does it run in this level?
            let level_badge = level_uses.get(&record.path).map(|(use_, why)| {
                use crate::level_scripts::Use;
                let (text, color) = match use_ {
                    Use::Always => (tr("every level"), 0x5fd08a),
                    Use::InLevel => (tr("this level"), ui::ACCENT),
                    Use::NotUsed => (tr("unused here"), 0x8a8a8a),
                };
                div()
                    .id(("content-level-use", index))
                    .when(!list, |badge| badge.absolute().top(px(4.)).left(px(4.)))
                    .flex_none()
                    .px_1()
                    .rounded(px(3.))
                    .bg(ui::with_alpha(0x111111, 0.85))
                    .border_1()
                    .border_color(rgb(color))
                    .text_xs()
                    .text_color(rgb(color))
                    .child(text)
                    .tooltip(ui::tooltip(why.clone()))
            });
            let label = match renaming.as_ref().filter(|(renamed, _)| *renamed == path) {
                Some((_, input)) => div().w_full().id("content-rename").on_click(|_, _, cx| cx.stop_propagation()).child(Input::new(input).xsmall()).into_any_element(),
                None => div()
                    .w_full()
                    .text_xs()
                    .when(!list, |label| label.text_center())
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(name.clone())
                    .into_any_element(),
            };
            let kind_text = div().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(tr(project::kind_label(kind)));
            let item = div()
                .id(("content-asset", index))
                .relative()
                .cursor_pointer()
                .when(is_selected, |item| item.bg(rgb(ui::SELECTED)))
                .when(!is_selected, |item| item.hover(|item| item.bg(rgb(ui::ROW_HOVER))));
            let item = if list {
                // A row: picture, name, type, folder (in search results) and size.
                let folder_text = project::parent_folder(&record.path).filter(|folder| !folder.is_empty()).map_or_else(|| "Content".to_owned(), |folder| format!("Content/{folder}"));
                item.flex()
                    .items_center()
                    .gap_2()
                    .h(px(LIST_ROW_HEIGHT))
                    .px_2()
                    .border_b_1()
                    .border_color(rgb(ui::ROW_LINE))
                    .child(
                        div()
                            .flex_none()
                            .size(px(picture_size))
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_b_1()
                            .border_color(rgb(kind_color(kind)))
                            .child(picture),
                    )
                    .child(div().flex_1().min_w(px(80.)).flex().items_center().gap_1().children(start_badge).child(label).children(level_badge))
                    .children(preview_button)
                    .child(div().w(px(LIST_KIND_WIDTH)).flex_none().child(kind_text))
                    .when(searching, |row| {
                        row.child(div().w(px(LIST_FOLDER_WIDTH)).flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(folder_text))
                    })
                    .child(div().w(px(LIST_SIZE_WIDTH)).flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).text_right().child(file_size(record.size)))
            } else {
                item.w(px(tile_width))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .p_1()
                    .rounded(px(4.))
                    .child(
                        div()
                            .relative()
                            .size(px(thumb))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .bg(rgb(0x1b1b1b))
                            .border_b_2()
                            .border_color(rgb(kind_color(kind)))
                            .child(picture)
                            .children(preview_button)
                            .children(start_badge)
                            .children(level_badge),
                    )
                    .child(label)
                    .child(kind_text)
            };
            tiles.push(
                item.when(kind == AssetKind::Effect, |item| {
                    item.on_hover(move |hovered, window, _| crate::thumbnail_view::set_hovered(&hover_path, *hovered, window))
                })
                .on_mouse_down(MouseButton::Right, {
                    let path = path.clone();
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_menu(event.position, Some(path.clone()), cx);
                    })
                })
                .on_click(move |event, _, cx| {
                    let selected = path.clone();
                    state.update(cx, |state, cx| {
                        state.selected = Some(selected);
                        cx.notify();
                    });
                    // Single click: select, and a sound starts playing (another
                    // single click stops it). Double click: the asset's tab in the
                    // Asset Editor, leaving alone the preview the first click
                    // started; a scene opens in the level.
                    match event.click_count() {
                        1 if kind == AssetKind::Audio => {
                            if let Some(source) = source.clone() {
                                crate::audio_preview::toggle(&path, source);
                            }
                        }
                        2 => crate::asset_actions::open_asset(&path, cx),
                        _ => {}
                    }
                })
                .on_drag(drag, move |drag: &DraggedAsset, _, _, cx| {
                    let thumbnail = preview_thumb.clone();
                    ASSET_DRAG.store(true, std::sync::atomic::Ordering::Relaxed);
                    cx.new(|_| DragPreview { label: drag.label.clone(), thumbnail })
                })
                .when(!menu_open, |item| item.tooltip(crate::asset_picker::tooltip(record.path.clone())))
                .children(flash)
                .into_any_element(),
            );
        }
        if records.is_empty() && searching {
            tiles.push(div().p_2().text_sm().text_color(rgb(ui::TEXT_DIM)).child(tr("No assets match the search.")).into_any_element());
        }
        let item_count = tiles.len();
        let slider = self.ensure_size_slider(window, cx);
        // The column titles of the list view.
        let header = list.then(|| {
            let title = |text: &'static str| div().text_xs().text_color(rgb(ui::TEXT_DIM)).font_weight(gpui::FontWeight::SEMIBOLD).child(tr(text));
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(LIST_ROW_HEIGHT))
                .px_2()
                .pr_4()
                .border_b_1()
                .border_color(rgb(ui::BORDER))
                .bg(rgb(ui::HEADER_BG))
                .child(div().flex_none().w(px(picture_size)))
                .child(div().flex_1().min_w(px(80.)).child(title("Name")))
                .child(div().w(px(LIST_KIND_WIDTH)).flex_none().child(title("Type")))
                .when(searching, |row| row.child(div().w(px(LIST_FOLDER_WIDTH)).flex_none().child(title("Folder"))))
                .child(div().w(px(LIST_SIZE_WIDTH)).flex_none().flex().justify_end().child(title("Size")))
        });
        let footer = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(px(28.))
            .px_2()
            .border_t_1()
            .border_color(rgb(ui::BORDER))
            .bg(rgb(ui::HEADER_BG))
            .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("{count} items", &[("count", &item_count)])))
            .child(div().flex_1())
            .child(
                ui::icon_button("content-view-list", "content-list", None, list, |_, _, cx| set_thumbnail_size(0, cx))
                    .tooltip(ui::tooltip(tr("List view (Ctrl+Mouse Wheel down)"))),
            )
            .child(
                div()
                    .id("content-thumbnail-size")
                    .w(px(120.))
                    .px_1()
                    .child(Slider::new(&slider))
                    .tooltip(ui::tooltip(tr("Thumbnail size (Ctrl+Mouse Wheel)"))),
            )
            .child(
                ui::icon_button("content-view-tiles", "content-tiles", None, !list, |_, _, cx| {
                    if thumbnail_size(cx) == 0 {
                        set_thumbnail_size(DEFAULT_THUMBNAIL_SIZE, cx);
                    }
                })
                .tooltip(ui::tooltip(tr("Thumbnails (Ctrl+Mouse Wheel up)"))),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(searching.then(|| filter_bar(records.len(), cx)))
            .children(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .flex()
                    .flex_col()
                    .child(ui::scroll_column("content-grid", &self.grid_scroll, |this| {
                        let this = if list { this.flex().flex_col().pr_3() } else { this.flex().flex_wrap().content_start().gap_2().p_2().pr_4() };
                        this.on_mouse_down(MouseButton::Right, cx.listener(|this, event: &MouseDownEvent, _, cx| this.open_menu(event.position, None, cx)))
                            .children(tiles)
                    }))
                    .child(zoom_listener()),
            )
            .child(footer)
            .into_any_element()
    }
}

/// Il filtro dopo un clic su un tipo (`None`: All). Senza Ctrl resta solo
/// quel tipo; con Ctrl si aggiunge o si toglie.
fn toggle_kind(kinds: &mut Vec<AssetKind>, kind: Option<AssetKind>, add: bool) {
    match kind {
        None => kinds.clear(),
        Some(kind) if add => {
            if let Some(at) = kinds.iter().position(|k| *k == kind) {
                kinds.remove(at);
            } else {
                kinds.push(kind);
            }
        }
        Some(kind) => {
            kinds.clear();
            kinds.push(kind);
        }
    }
}

/// La barra che dice che la vista è filtrata ("Filtering: Audio · 3 of 154 ·
/// Clear"), come i chip dei filtri di Unreal.
fn filter_bar(shown: usize, cx: &mut Context<ContentBrowserPanel>) -> impl IntoElement {
    let state = ProjectState::global(cx);
    let (kind, search, total, in_level_only) = {
        let s = state.read(cx);
        (s.kind_filter.clone(), s.search.trim().to_owned(), s.current.as_ref().map_or(0, |open| open.db.assets.len()), s.in_level_only)
    };
    let mut parts: Vec<String> = Vec::new();
    if in_level_only {
        parts.push(tr("scripts in this level").to_string());
    }
    if !kind.is_empty() {
        parts.push(kind.iter().map(|kind| tr(project::kind_label(*kind)).to_string()).collect::<Vec<_>>().join(", "));
    }
    if !search.is_empty() {
        parts.push(format!("\"{search}\""));
    }
    let label = trf("Filtering: {what}", &[("what", &parts.join(" · "))]);
    let count = trf("{shown} of {total}", &[("shown", &shown), ("total", &total)]);
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py(px(3.))
        .bg(rgb(0x2b3340))
        .border_b_1()
        .border_color(rgb(ui::ACCENT))
        .text_xs()
        .child(div().text_color(rgb(ui::ACCENT)).child("⏷"))
        .child(div().text_color(rgb(0xffffff)).child(label))
        .child(div().text_color(rgb(ui::TEXT_DIM)).child(format!("· {count} · {}", tr("all subfolders"))))
        .child(div().flex_1())
        .child(ui::tool_button("content-clear-filters", tr("Clear"), false, move |_, _, cx| {
            state.update(cx, |state, cx| {
                state.clear_filters();
                cx.notify();
            })
        }))
}

/// La cartella aperta, un pezzo alla volta: ognuno ci porta.
fn breadcrumb(cx: &gpui::App) -> Vec<AnyElement> {
    let state = ProjectState::global(cx).read(cx);
    let mut parts = vec![(tr("Content").to_string(), String::new())];
    let mut path = String::new();
    for part in state.folder.split('/').filter(|part| !part.is_empty()) {
        path = if path.is_empty() { part.to_owned() } else { format!("{path}/{part}") };
        parts.push((part.to_owned(), path.clone()));
    }
    let last = parts.len() - 1;
    parts
        .into_iter()
        .enumerate()
        .map(|(index, (label, folder))| {
            div()
                .flex()
                .items_center()
                .when(index > 0, |this| this.child(div().px(px(2.)).child("›")))
                .child(
                    div()
                        .id(("content-crumb", index))
                        .px_1()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .when(index == last, |this| this.text_color(rgb(ui::TEXT)))
                        .hover(|this| this.bg(rgb(ui::ROW_HOVER)).text_color(rgb(0xffffff)))
                        .child(label)
                        .on_click(move |_, _, cx| open_folder(&folder, cx)),
                )
                .into_any_element()
        })
        .collect()
}

/// Il giallo delle cartelle.
const FOLDER_COLOR: u32 = 0xd8b45a;

fn open_folder(folder: &str, cx: &mut gpui::App) {
    ProjectState::global(cx).update(cx, |state, cx| {
        state.folder = folder.to_owned();
        cx.notify();
    });
}

/// Il lampeggio di un asset appena trovato con "Show in Content Browser".
fn flash(serial: u64) -> AnyElement {
    ui::flash("content-flash", serial)
}

struct FolderTile {
    id: gpui::ElementId,
    icon: &'static str,
    label: SharedString,
    folder: String,
}

impl ContentBrowserPanel {
    /// Un click seleziona la cartella, due la aprono.
    fn folder_tile(&self, tile: FolderTile, list: bool, thumb: f32, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let selected = self.selected_folder.as_deref() == Some(tile.folder.as_str()) && ProjectState::global(cx).read(cx).selected.is_none();
        let folder = tile.folder;
        let label = div().w_full().text_xs().when(!list, |label| label.text_center()).overflow_hidden().text_ellipsis().whitespace_nowrap().child(tile.label);
        let item = div()
            .id(tile.id)
            .cursor_pointer()
            .when(selected, |tile| tile.bg(rgb(ui::SELECTED)))
            .when(!selected, |tile| tile.hover(|tile| tile.bg(rgb(ui::ROW_HOVER))));
        let item = if list {
            item.flex()
                .items_center()
                .gap_2()
                .h(px(LIST_ROW_HEIGHT))
                .px_2()
                .border_b_1()
                .border_color(rgb(ui::ROW_LINE))
                .child(div().flex_none().size(px(20.)).flex().items_center().justify_center().child(crate::icons::icon(tile.icon, FOLDER_COLOR, 16.)))
                .child(label)
        } else {
            item.w(px(thumb + 16.))
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .p_1()
                .rounded(px(4.))
                .child(div().size(px(thumb)).flex().items_center().justify_center().child(crate::icons::icon(tile.icon, FOLDER_COLOR, (thumb * 0.6).round())))
                .child(label)
        };
        item
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    open_folder(&folder, cx);
                } else {
                    this.selected_folder = Some(folder.clone());
                    ProjectState::global(cx).update(cx, |state, cx| {
                        state.selected = None;
                        cx.notify();
                    });
                }
            }))
    }
}

/// Colore della striscia sotto la miniatura, come in Unreal.
pub fn kind_color(kind: AssetKind) -> u32 {
    match kind {
        AssetKind::Gltf => 0x3fa9e0,
        AssetKind::Texture => 0xc0504d,
        AssetKind::HdrTexture => 0xd88a3a,
        AssetKind::Buffer => 0x7a7a7a,
        AssetKind::Shader => 0x6fbf73,
        AssetKind::Audio => 0x9b6fd8,
        AssetKind::AudioMixer => 0xb48ae6,
        AssetKind::AnimGraph => 0x4fc3a1,
        AssetKind::Effect => 0xe0a03f,
        AssetKind::VectorField => 0xc98a3a,
        AssetKind::Splat => crate::icons::SPLAT_COLOR,
        AssetKind::Scene => crate::icons::SCENE_COLOR,
        AssetKind::Terrain => 0x8fb86a,
        AssetKind::Material => 0x5fc98f,
        AssetKind::MaterialInstance => 0x8fd6b0,
        AssetKind::MaterialFunction => 0x4fb3bf,
        AssetKind::Ui => 0x4fc1c9,
        AssetKind::UiTheme => 0x7fb7d4,
        AssetKind::Locale => 0xa0b46a,
        AssetKind::Font => 0xc9c9c9,
        AssetKind::Script => 0x56d4dd,
    }
}

/// L'icona di un tipo di asset (Content Browser, filtri, documenti).
pub fn kind_icon_name(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Gltf => "mesh",
        AssetKind::Texture => "texture",
        AssetKind::HdrTexture => "hdr",
        AssetKind::Buffer => "buffer",
        AssetKind::Shader => "shader",
        AssetKind::Audio => "audio",
        AssetKind::AudioMixer => "audio-mixer",
        AssetKind::AnimGraph => "animation",
        AssetKind::Effect => "particles",
        AssetKind::VectorField => "fx-vector-field",
        AssetKind::Splat => "splat",
        AssetKind::Scene => "scene",
        AssetKind::Terrain => "terrain",
        AssetKind::Material => "material",
        AssetKind::MaterialInstance => "material-instance",
        AssetKind::MaterialFunction => "material-function",
        AssetKind::Ui => "ui",
        AssetKind::UiTheme => "appearance",
        AssetKind::Locale => "language",
        AssetKind::Font => "font",
        AssetKind::Script => "script",
    }
}

/// Icona del tipo nelle schede dei documenti.
pub fn kind_icon_small(kind: AssetKind) -> AnyElement {
    crate::icons::icon(kind_icon_name(kind), kind_color(kind), 14.).into_any_element()
}

/// Icona del tipo nell'intestazione di un documento.
pub fn kind_icon_large(kind: AssetKind) -> AnyElement {
    crate::icons::icon(kind_icon_name(kind), kind_color(kind), 36.).into_any_element()
}

/// Icona per i tipi senza miniatura (o mentre la miniatura si genera).
fn kind_icon(kind: AssetKind, loading: bool, thumb: f32) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .child(crate::icons::icon(kind_icon_name(kind), kind_color(kind), (thumb * 0.5).round()))
        // Small tiles have no room for the word.
        .when(loading && thumb >= 72., |icon| icon.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("loading…"))))
}

panel_presentation!(ContentBrowserPanel, PanelKind::ContentBrowser);

impl BasePanel for ContentBrowserPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::ContentBrowser.name()
    }
}

impl Render for ContentBrowserPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let search = self.ensure_search(window, cx);
        let breadcrumb = breadcrumb(cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::ContentBrowser))
            .child(self.toolbar(&search, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        div()
                            .w(px(200.))
                            .flex_shrink_0()
                            .border_r_1()
                            .border_color(rgb(ui::BORDER))
                            .bg(rgb(0x1f1f1f))
                            .child(self.folder_tree(cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .text_color(rgb(ui::TEXT_DIM))
                                    .border_b_1()
                                    .border_color(rgb(ui::BORDER))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .flex()
                                    .items_center()
                                    .children(breadcrumb),
                            )
                            .child(div().flex_1().min_h(px(0.)).child(self.grid(window, cx))),
                    ),
            )
            .children(self.menu.clone().map(|(position, asset)| self.render_menu(position, asset, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_sizes_snap_to_the_steps() {
        assert_eq!(snap_thumbnail_size(0), 0);
        // Closer to the list than to the smallest tiles.
        assert_eq!(snap_thumbnail_size(20), 0);
        assert_eq!(snap_thumbnail_size(30), 48);
        assert_eq!(snap_thumbnail_size(90), 88);
        assert_eq!(snap_thumbnail_size(10_000), 224);
        assert_eq!(size_index(0), 0);
        assert_eq!(THUMBNAIL_SIZES[size_index(DEFAULT_THUMBNAIL_SIZE)], DEFAULT_THUMBNAIL_SIZE);
        assert_eq!(file_size(512), "512 B");
        assert_eq!(file_size(2048), "2.0 KB");
        assert_eq!(file_size(3 * 1024 * 1024), "3.0 MB");
    }

    #[test]
    fn closed_folders_hide_their_content() {
        let folders: Vec<String> = ["", "a", "a-b", "a/x", "a/x/y", "b"].map(str::to_owned).to_vec();
        let view = |expanded: &[&str]| -> Vec<(String, usize, bool)> {
            let expanded = expanded.iter().map(|path| (*path).to_owned()).collect();
            folder_rows(&folders, &expanded).into_iter().map(|row| (row.path, row.depth, row.open)).collect()
        };
        assert_eq!(view(&[]), [("".into(), 0, false)]);
        // I figli stanno sotto il loro genitore, anche con nomi che comincia uguale.
        assert_eq!(
            view(&["", "a"]),
            [("".into(), 0, true), ("a".into(), 1, true), ("a/x".into(), 2, false), ("a-b".into(), 1, false), ("b".into(), 1, false)]
        );
    }
}
