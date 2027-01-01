//! Outliner: the hierarchy of entities (Bevy parents and children, from `ChildOf`).
//!
//! - Search by name: the entities found and their ancestors remain.
//! - Multiple selection: Ctrl+click adds or removes, Shift+click selects
//!   a range.
//! - Dragging rows onto another row changes the parent; in the empty space at
//!   the bottom they become roots. Siblings are in name order.
//! - F2 or double click renames; right click opens the context menu.

use super::{PanelKind, Panels, bounds_tracker, panel_presentation};
use crate::actions;
use crate::brp::{EntityRow, entity_label};
use crate::context_menu::{self, ContextMenu};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, MouseButton, MouseDownEvent, Pixels, Point,
    Render, ScrollStrategy, SharedString, Subscription, Task, UniformListScrollHandle, Window, WindowId, div, prelude::*, px, rgb, uniform_list,
};
use gpui_component::Sizable as _;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::dock::BasePanel;
use gpui_component::input::{Input, InputEvent, InputState};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// The height of a row: all the same, so that only those in view are made.
const ROW: f32 = 26.;
/// Rows of nothing after the last one: a place to drop what goes out of its parent.
const BLANK_ROWS: usize = 3;
/// From how many objects the tree is made on another thread.
const MANY: usize = 5_000;

/// What the rows come from.
#[derive(Clone)]
struct RowsFrom {
    entities: Arc<Vec<EntityRow>>,
    empty_folders: BTreeSet<String>,
    collapsed: HashSet<u64>,
    filter: String,
}

impl PartialEq for RowsFrom {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.entities, &other.entities) && self.empty_folders == other.empty_folders && self.collapsed == other.collapsed && self.filter == other.filter
    }
}

impl RowsFrom {
    /// The rows, and how many objects there are and are loaded.
    fn make(&self) -> Made {
        // The level's settings entity is the Level row, not a row of its own.
        let shown: Vec<&EntityRow> = self.entities.iter().filter(|row| !row.kinds.contains(&crate::icons::EntityIcon::LevelSettings)).collect();
        let folders = crate::session::folders::folders_of(&self.entities, &self.empty_folders);
        Made { count: shown.len(), loaded: shown.iter().filter(|row| !row.away).count(), rows: flatten(&shown, &folders, &self.collapsed, &self.filter).into() }
    }
}

#[derive(Clone, Default)]
struct Made {
    rows: Arc<Vec<TreeRow>>,
    count: usize,
    loaded: usize,
}

/// Rows dragged in the Outliner.
#[derive(Clone)]
pub struct OutlinerDrag {
    entities: Vec<u64>,
    /// Dragged folders (paths).
    folders: Vec<String>,
    label: SharedString,
}

/// What the context menu was opened on.
#[derive(Clone, Debug, PartialEq)]
enum MenuTarget {
    Empty,
    Entity(u64),
    Folder(String),
}

type MenuRun = Rc<dyn Fn(&mut OutlinerPanel, &mut Window, &mut Context<OutlinerPanel>)>;
/// (icon, item, enabled, action, hint); `None` in its place is a separator.
type MenuItem = (&'static str, SharedString, bool, MenuRun, Option<SharedString>);

/// The color of folders.
const FOLDER_COLOR: u32 = 0xc9a45c;

struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(3.))
            .bg(rgb(ui::SELECTED))
            .text_sm()
            .text_color(rgb(0xffffff))
            .child(self.0.clone())
    }
}

pub struct OutlinerPanel {
    focus: FocusHandle,
    collapsed: HashSet<u64>,
    search: Option<(Entity<InputState>, Subscription)>,
    /// Search text set from outside (external control), applied at the
    /// next draw.
    pending_filter: Option<String>,
    /// The window the text boxes were created in.
    inputs_window: Option<WindowId>,
    /// Rename in progress: entity and text box.
    renaming: Option<(u64, Entity<InputState>, Subscription)>,
    /// Rename requested (F2) but not started yet: a window is needed.
    rename_request: Option<u64>,
    /// Starting point of Shift+click.
    anchor: Option<u64>,
    /// Open context menu.
    menu: Option<ContextMenu>,
    /// The chosen folder (folders are not entities: they are selected here).
    selected_folder: Option<String>,
    /// Rename of a folder requested but not started yet.
    folder_rename_request: Option<String>,
    scroll: UniformListScrollHandle,
    made: Made,
    made_from: Option<RowsFrom>,
    making: Option<Task<()>>,
    /// An entity to bring into view (and blink, for "show in Outliner").
    reveal: Option<Reveal>,
    /// The primary selected entity the Outliner last followed: when the
    /// selection changes elsewhere (the viewport), the row comes into view.
    followed: Option<u64>,
    /// The level row is folded: no entity shows under it.
    level_collapsed: bool,
}

/// An entity the Outliner brings into view.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Reveal {
    entity: u64,
    /// Changes at every request, so a new blink starts.
    serial: u64,
    /// Still to scroll to.
    scroll: bool,
    /// The row blinks (explicit "show in Outliner" only).
    flash: bool,
}

/// A row of the tree, already in display order.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeRow {
    pub id: u64,
    pub label: String,
    pub depth: usize,
    pub has_children: bool,
    /// Last among the visible siblings: the guide line ends in an elbow.
    pub is_last: bool,
    /// For each level above the parent: whether the vertical line continues
    /// (the ancestor at that level has more siblings below).
    pub guides: Vec<bool>,
    pub icon: crate::icons::EntityIcon,
    /// The other types of the entity (sound, particles…), as badges.
    pub extras: Vec<crate::icons::EntityIcon>,
    /// The Tarsia script the entity runs, next to the name.
    pub script: Option<String>,
    /// The actor it is an instance of.
    pub actor: Option<String>,
    /// An Outliner folder (its path) instead of an entity.
    pub folder: Option<String>,
    /// An object of a large world that is not loaded.
    pub away: bool,
}

/// The parent of a tree row.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Parent {
    Root,
    Entity(u64),
    Folder(String),
}

/// A node of the tree: a folder or an entity.
#[derive(Clone, Copy)]
enum Node<'a> {
    Folder(&'a str),
    Entity(&'a EntityRow),
}

/// Flattens the hierarchy into rows, skipping the children of closed nodes.
/// At the top and inside each folder, folders come first, then entities, in
/// name order; a parent that is not in the list (for example an editor
/// entity) makes the child a root. Roots live in their own
/// folder (`folders` are all the folders, including empty ones). With a
/// filter, the entities whose name contains it remain, with their ancestors and
/// the folders that contain them, all open.
pub fn flatten(entities: &[&EntityRow], folders: &BTreeSet<String>, collapsed: &HashSet<u64>, filter: &str) -> Vec<TreeRow> {
    let ids: HashSet<u64> = entities.iter().map(|row| row.id).collect();
    let label = |row: &EntityRow| row.name.clone().unwrap_or_else(|| entity_label(row.id));
    let by_name = |a: &EntityRow, b: &EntityRow| match (&a.name, &b.name) {
        (Some(a), Some(b)) => crate::folders::natural_cmp(a, b),
        _ => crate::folders::natural_cmp(&label(a), &label(b)),
    };
    let parent_of = |row: &EntityRow| match row.parent.filter(|parent| ids.contains(parent)) {
        Some(parent) => Parent::Entity(parent),
        None => row.folder.clone().map_or(Parent::Root, Parent::Folder),
    };
    let mut children: HashMap<Parent, Vec<Node>> = HashMap::new();
    for folder in folders {
        let parent = crate::folders::parent(folder).map_or(Parent::Root, |parent| Parent::Folder(parent.to_owned()));
        children.entry(parent).or_default().push(Node::Folder(folder));
    }
    for &row in entities {
        children.entry(parent_of(row)).or_default().push(Node::Entity(row));
    }
    for siblings in children.values_mut() {
        siblings.sort_by(|a, b| match (a, b) {
            (Node::Folder(a), Node::Folder(b)) => crate::folders::natural_cmp(a, b),
            (Node::Folder(_), Node::Entity(_)) => std::cmp::Ordering::Less,
            (Node::Entity(_), Node::Folder(_)) => std::cmp::Ordering::Greater,
            (Node::Entity(a), Node::Entity(b)) => by_name(a, b).then(a.id.cmp(&b.id)),
        });
    }

    // With a filter: the entities found, their ancestors and their folders.
    let filter = filter.trim().to_lowercase();
    let visible: Option<(HashSet<u64>, HashSet<String>)> = (!filter.is_empty()).then(|| {
        let rows: HashMap<u64, &EntityRow> = entities.iter().map(|&row| (row.id, row)).collect();
        let mut shown = HashSet::new();
        let mut shown_folders = HashSet::new();
        for &row in entities.iter().filter(|row| label(row).to_lowercase().contains(&filter)) {
            let mut current = Some(row);
            while let Some(row) = current {
                if !shown.insert(row.id) {
                    break;
                }
                match parent_of(row) {
                    Parent::Entity(parent) => current = rows.get(&parent).copied(),
                    Parent::Folder(folder) => {
                        shown_folders.extend(crate::folders::with_ancestors(&folder).map(str::to_owned));
                        current = None;
                    }
                    Parent::Root => current = None,
                }
            }
        }
        (shown, shown_folders)
    });
    let is_shown = |node: &Node| match (&visible, node) {
        (None, _) => true,
        (Some((shown, _)), Node::Entity(row)) => shown.contains(&row.id),
        (Some((_, folders)), Node::Folder(path)) => folders.contains(*path),
    };
    let kids_of = |key: &Parent| -> Vec<Node> { children.get(key).map(|kids| kids.iter().copied().filter(|node| is_shown(node)).collect()).unwrap_or_default() };

    // (node, depth, last among siblings, guide lines)
    let mut out = Vec::new();
    let roots = kids_of(&Parent::Root);
    let count = roots.len();
    let mut stack: Vec<(Node, usize, bool, Vec<bool>)> =
        roots.into_iter().enumerate().rev().map(|(index, node)| (node, 0, index + 1 == count, Vec::new())).collect();
    while let Some((node, depth, is_last, guides)) = stack.pop() {
        let (key, id) = match node {
            Node::Folder(path) => (Parent::Folder(path.to_owned()), crate::folders::row_id(path)),
            Node::Entity(row) => (Parent::Entity(row.id), row.id),
        };
        let kids = kids_of(&key);
        let has_children = !kids.is_empty();
        out.push(match node {
            Node::Folder(path) => TreeRow {
                id,
                label: crate::folders::leaf(path).to_owned(),
                depth,
                has_children,
                is_last,
                guides: guides.clone(),
                icon: crate::icons::EntityIcon::Group,
                extras: Vec::new(),
                script: None,
                actor: None,
                folder: Some(path.to_owned()),
                away: false,
            },
            Node::Entity(row) => TreeRow {
                id,
                label: label(row),
                depth,
                has_children,
                is_last,
                guides: guides.clone(),
                icon: crate::icons::classify(&row.kinds, has_children),
                // The script has its own label next to the name, not a badge.
                extras: crate::icons::extras(&row.kinds, crate::icons::classify(&row.kinds, has_children))
                    .into_iter()
                    .filter(|kind| *kind != crate::icons::EntityIcon::Script || row.script.is_none())
                    .collect(),
                script: row.script.clone(),
                actor: row.actor.clone(),
                folder: None,
                away: row.away,
            },
        });
        if visible.is_some() || !collapsed.contains(&id) {
            let count = kids.len();
            // The first line is the level's: under the level row it runs while
            // more rows of the top follow (without the level row it is dropped).
            let mut kid_guides = guides;
            kid_guides.push(!is_last);
            stack.extend(kids.into_iter().enumerate().rev().map(|(index, kid)| (kid, depth + 1, index + 1 == count, kid_guides.clone())));
        }
    }
    out
}

/// Indent of one level of the tree, in pixels.
pub(super) const INDENT: f32 = 14.;
const GUIDE_COLOR: u32 = 0x686868;

/// The guide lines of a row: the verticals
/// of the ancestors that have more siblings below and the elbow toward the row.
/// The columns are centered on the small triangle of each level.
pub(super) fn tree_guides(depth: usize, has_children: bool, is_last: bool, guides: &[bool]) -> Vec<AnyElement> {
    let mut out = Vec::new();
    if depth == 0 {
        return out;
    }
    let column = |level: usize| 6. + level as f32 * INDENT + INDENT / 2.;
    for (level, continues) in guides.iter().enumerate() {
        if *continues {
            out.push(div().absolute().top_0().bottom_0().left(px(column(level))).w(px(1.)).bg(rgb(GUIDE_COLOR)).into_any_element());
        }
    }
    let level = depth - 1;
    let x = column(level);
    // Vertical of the parent: down to mid-row if it is the last child.
    out.push(
        div()
            .absolute()
            .top_0()
            .when(is_last, |line| line.h(px(11.)))
            .when(!is_last, |line| line.bottom_0())
            .left(px(x))
            .w(px(1.))
            .bg(rgb(GUIDE_COLOR))
            .into_any_element(),
    );
    // The horizontal arm reaches the small triangle, or the icon if there are no children.
    let reach = if has_children { INDENT / 2. - 2. } else { INDENT + 1. };
    out.push(div().absolute().top(px(11.)).left(px(x)).w(px(INDENT / 2. + reach)).h(px(1.)).bg(rgb(GUIDE_COLOR)).into_any_element());
    out
}

/// The selection after a click: Ctrl adds or removes, Shift takes
/// the range from the anchor in row order.
pub fn click_selection(current: &[u64], rows: &[u64], clicked: u64, anchor: Option<u64>, ctrl: bool, shift: bool) -> Vec<u64> {
    if shift
        && let Some(anchor) = anchor
        && let (Some(from), Some(to)) = (rows.iter().position(|id| *id == anchor), rows.iter().position(|id| *id == clicked))
    {
        let (start, end) = if from <= to { (from, to) } else { (to, from) };
        let mut range: Vec<u64> = rows[start..=end].to_vec();
        // The clicked one becomes the primary (last).
        range.retain(|id| *id != clicked);
        range.push(clicked);
        return range;
    }
    if ctrl {
        let mut selection = current.to_vec();
        if selection.contains(&clicked) {
            selection.retain(|id| *id != clicked);
        } else {
            selection.push(clicked);
        }
        return selection;
    }
    vec![clicked]
}

impl OutlinerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |this, session, cx| {
            this.follow_selection(session.read(cx));
            cx.notify();
        })
        .detach();
        Self {
            focus: cx.focus_handle(),
            collapsed: HashSet::new(),
            level_collapsed: false,
            search: None,
            pending_filter: None,
            inputs_window: None,
            renaming: None,
            rename_request: None,
            anchor: None,
            menu: None,
            selected_folder: None,
            folder_rename_request: None,
            scroll: UniformListScrollHandle::new(),
            made: Made::default(),
            made_from: None,
            making: None,
            reveal: None,
            followed: None,
        }
    }

    /// The rows of the tree. Those of a level with many objects are made on another thread:
    /// until they are ready the ones of before stay.
    fn rows(&mut self, filter: String, cx: &mut Context<Self>) -> Made {
        let session = Session::global(cx).read(cx);
        let from = RowsFrom { entities: session.entities.clone(), empty_folders: session.empty_folders.clone(), collapsed: self.collapsed.clone(), filter };
        if self.made_from.as_ref() == Some(&from) || self.making.is_some() {
            return self.made.clone();
        }
        if from.entities.len() < MANY {
            self.made = from.make();
            self.made_from = Some(from);
            return self.made.clone();
        }
        self.making = Some(cx.spawn(async move |this, cx| {
            let (made, from) = cx.background_executor().spawn(async move { (from.make(), from) }).await;
            let _ = this.update(cx, |this, cx| {
                this.made = made;
                this.made_from = Some(from);
                this.making = None;
                cx.notify();
            });
        }));
        self.made.clone()
    }

    /// The first row in view.
    fn top_row(&self) -> usize {
        let offset = self.scroll.0.borrow().base_handle.offset().y;
        (-offset / px(ROW)).max(0.) as usize
    }

    /// Opens the parents and the folders of `entity`, so its row is in the tree.
    fn expand_to(&mut self, entity: u64, session: &Session) {
        let mut current = session.entities.iter().find(|row| row.id == entity);
        let mut seen = HashSet::new();
        while let Some(row) = current {
            if !seen.insert(row.id) {
                break;
            }
            if row.id != entity {
                self.collapsed.remove(&row.id);
            }
            match row.parent.and_then(|parent| session.entities.iter().find(|other| other.id == parent)) {
                Some(parent) => current = Some(parent),
                None => {
                    // A root: its folder and the folders around it open.
                    if let Some(folder) = &row.folder {
                        for path in crate::folders::with_ancestors(folder) {
                            self.collapsed.remove(&crate::folders::row_id(path));
                        }
                    }
                    current = None;
                }
            }
        }
    }

    /// The primary selected entity changed (in the viewport, from the control
    /// API, anywhere): its row comes into view, without blinking and
    /// without bringing the Outliner to the front. A click in the Outliner
    /// itself finds the row already in view, so nothing moves.
    fn follow_selection(&mut self, session: &Session) {
        if session.selected == self.followed {
            return;
        }
        self.followed = session.selected;
        if let Some(entity) = session.selected {
            self.expand_to(entity, session);
            self.request_reveal(entity, false);
        }
    }

    /// Asks to bring `entity` into view at the next draw.
    fn request_reveal(&mut self, entity: u64, flash: bool) {
        let serial = self.reveal.map_or(1, |reveal| reveal.serial + 1);
        self.reveal = Some(Reveal { entity, serial, scroll: true, flash });
    }

    /// Selects an entity, opens its parents, scrolls the Outliner to it and
    /// makes its row blink (a click on an object in the Live panel or in
    /// Level Settings).
    pub fn reveal(entity: u64, cx: &mut App) {
        let session = Session::global(cx);
        session.update(cx, |session, cx| session.select(Some(entity), cx));
        let outliner = cx.global::<Panels>().outliner.clone();
        outliner.update(cx, |outliner, cx| {
            outliner.expand_to(entity, session.read(cx));
            outliner.request_reveal(entity, true);
            outliner.followed = Some(entity);
            cx.notify();
        });
        if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
            workspace.update(cx, |workspace, cx| workspace.show_panel(PanelKind::Outliner, cx));
        }
        cx.refresh_windows();
    }

    /// F2: renames the primary entity of the selection, or the chosen folder.
    pub fn start_rename_selected(cx: &mut App) {
        let outliner = cx.global::<Panels>().outliner.clone();
        let folder = outliner.read(cx).selected_folder.clone();
        let Some(selected) = Session::global(cx).read(cx).selected else {
            if folder.is_some() {
                outliner.update(cx, |outliner, cx| {
                    outliner.folder_rename_request = folder;
                    cx.notify();
                });
            }
            return;
        };
        outliner.update(cx, |outliner, cx| {
            outliner.rename_request = Some(selected);
            cx.notify();
        });
    }

    /// The current search filter.
    pub fn filter(&self, cx: &App) -> String {
        self.search.as_ref().map(|(input, _)| input.read(cx).value().to_string()).unwrap_or_default()
    }

    /// Sets the search text (external control).
    pub fn set_filter(text: String, cx: &mut App) {
        let outliner = cx.global::<Panels>().outliner.clone();
        outliner.update(cx, |outliner, cx| {
            outliner.pending_filter = Some(text);
            cx.notify();
        });
        cx.refresh_windows();
    }

    /// Renames a folder in its row.
    fn begin_folder_rename(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(crate::folders::leaf(&path).to_owned(), window, cx);
            input
        });
        let from = path.clone();
        let subscription = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let name = input.read(cx).value().trim().to_owned();
                this.renaming = None;
                let renamed = Session::global(cx).update(cx, |session, cx| session.rename_folder(&from, &name, cx));
                match renamed {
                    Ok(to) => {
                        if this.selected_folder.as_deref() == Some(from.as_str()) {
                            this.selected_folder = Some(to);
                        }
                    }
                    Err(err) => {
                        crate::toasts::Toast::error(tr("Cannot rename the folder")).text(format!("{err:#}")).show(cx);
                    }
                }
                cx.notify();
            }
        });
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.renaming = Some((crate::folders::row_id(&path), input, subscription));
        cx.notify();
    }

    /// Chooses a folder: the selected entities are deselected.
    fn select_folder(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        self.selected_folder = path;
        Session::global(cx).update(cx, |session, cx| session.set_selection(Vec::new(), cx));
        cx.notify();
    }

    fn begin_rename(&mut self, entity: u64, window: &mut Window, cx: &mut Context<Self>) {
        if crate::folders::is_folder_row(entity) {
            return;
        }
        let current = Session::global(cx).read(cx).display_name(entity);
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(current, window, cx);
            input
        });
        let subscription = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let name = input.read(cx).value().trim().to_owned();
                this.renaming = None;
                Session::global(cx).update(cx, |session, cx| session.rename(entity, name, cx));
                cx.notify();
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.renaming = Some((entity, input, subscription));
        cx.notify();
    }

    fn open_menu(&mut self, position: Point<Pixels>, target: MenuTarget, window: &mut Window, cx: &mut Context<Self>) {
        match &target {
            MenuTarget::Entity(row) => {
                self.selected_folder = None;
                let session = Session::global(cx);
                if !session.read(cx).selection.contains(row) {
                    session.update(cx, |session, cx| session.select(Some(*row), cx));
                }
            }
            MenuTarget::Folder(path) => self.select_folder(Some(path.clone()), cx),
            MenuTarget::Empty => {}
        }
        let items = self.menu_items(&target, cx);
        let panel = cx.weak_entity();
        self.menu = Some(ContextMenu::open(position, |this: &mut Self| &mut this.menu, window, cx, move |mut menu, window, cx| {
            if let MenuTarget::Entity(entity) = target {
                menu = crate::change_mesh::submenu(menu, entity, window, cx);
            }
            for item in items {
                let Some((icon, label, enabled, run, tip)) = item else {
                    menu = menu.separator();
                    continue;
                };
                let panel = panel.clone();
                let mut entry = context_menu::item(icon, label, tip).disabled(!enabled).on_click(move |_, window, cx| {
                    let _ = panel.update(cx, |this, cx| {
                        run(this, window, cx);
                        cx.notify();
                    });
                });
                if icon == "trash" {
                    entry = entry.danger();
                }
                menu = menu.item(entry);
            }
            menu
        }));
        cx.notify();
    }

    /// The entries of the menu of `target`.
    fn menu_items(&self, target: &MenuTarget, cx: &mut Context<Self>) -> Vec<Option<MenuItem>> {
        let mut items: Vec<Option<MenuItem>> = Vec::new();
        let command = |id: &'static str| -> MenuRun {
            Rc::new(move |_, _, cx| {
                actions::run(id, cx);
            })
        };
        let session = Session::global(cx).read(cx);
        let has_selection = !session.selection.is_empty();
        let can_paste = session.clipboard.is_some();
        match target {
            MenuTarget::Entity(entity) => {
                let entity = *entity;
                let name = session.entities.iter().find(|other| other.id == entity).and_then(|other| other.name.clone()).unwrap_or_else(|| entity_label(entity));
                let in_folder = session.entities.iter().any(|row| session.selection.contains(&row.id) && row.folder.is_some());
                items.push(Some((
                    "references",
                    tr("Show References"),
                    true,
                    Rc::new(move |_, _, cx| super::reference_viewer::show_entity_references(entity, name.clone(), cx)),
                    Some(tr("See which assets this entity uses, and who else uses them.")),
                )));
                if session.large_world.is_some() {
                    let name = session.display_name(entity);
                    items.push(Some((
                        "large-world",
                        tr("Why Is It Loaded?"),
                        true,
                        Rc::new(move |_, _, cx| super::large_world::explain(entity, name.clone(), cx)),
                        Some(tr("In a Large World only what is around the player and the camera is loaded.")),
                    )));
                }
                for path in crate::asset_actions::assets_of_selected(cx).into_iter().take(MENU_ASSETS) {
                    let name = crate::asset_picker::display_name(&path);
                    items.push(Some((
                        "browse",
                        trf("Show {name} in Content Browser", &[("name", &name)]).into(),
                        true,
                        Rc::new(move |_, _, cx| crate::asset_actions::show_in_content_browser(&path, cx)),
                        None,
                    )));
                }
                items.push(None);
                if session.entities.iter().any(|row| row.id == entity && row.kinds.contains(&crate::icons::EntityIcon::Procedural)) {
                    items.push(Some((
                        "unpack",
                        tr("Convert to Objects"),
                        !session.playing,
                        Rc::new(move |_, _, cx| Session::global(cx).update(cx, |session, cx| session.convert_procedural(entity, cx))),
                        Some(tr("Puts its models in the level one by one, in the place of this object: they do not follow the graph any more.")),
                    )));
                }
                items.extend(actor_items(entity, cx));
                items.push(None);
                items.push(Some((
                    "folder",
                    tr("Move to New Folder"),
                    true,
                    Rc::new(|this, _, cx| {
                        let selection = Session::global(cx).read(cx).selection.clone();
                        let path = Session::global(cx).update(cx, |session, cx| session.new_folder(None, selection, cx));
                        this.selected_folder = None;
                        this.folder_rename_request = Some(path);
                    }),
                    Some(tr("Folders only keep the level tidy: they do not change the game.")),
                )));
                if in_folder {
                    items.push(Some((
                        "folder-up",
                        tr("Remove from Folder"),
                        true,
                        Rc::new(|_, _, cx| {
                            let selection = Session::global(cx).read(cx).selection.clone();
                            Session::global(cx).update(cx, |session, cx| session.move_to_folder(selection, None, cx));
                        }),
                        None,
                    )));
                }
                items.push(None);
                items.push(Some(("rename", tr("Rename"), true, command("edit.rename"), None)));
                items.push(Some(("duplicate", tr("Duplicate"), has_selection, command("edit.duplicate"), None)));
                items.push(Some(("document", tr("Copy"), has_selection, command("edit.copy"), None)));
                items.push(Some(("open", tr("Paste"), can_paste, command("edit.paste"), None)));
                items.push(Some(("trash", tr("Delete"), has_selection, command("edit.delete"), None)));
            }
            MenuTarget::Folder(path) => {
                let contents = session.entities_in_folder(path);
                let (sub, select, rename, delete) = (path.clone(), path.clone(), path.clone(), path.clone());
                items.push(Some((
                    "folder",
                    tr("New Subfolder"),
                    true,
                    Rc::new(move |this, _, cx| {
                        let path = Session::global(cx).update(cx, |session, cx| session.new_folder(Some(sub.clone()), Vec::new(), cx));
                        this.collapsed.remove(&crate::folders::row_id(&sub));
                        this.folder_rename_request = Some(path);
                    }),
                    None,
                )));
                items.push(Some((
                    "outliner",
                    tr("Select Contents"),
                    !contents.is_empty(),
                    Rc::new(move |this, _, cx| {
                        let contents = Session::global(cx).read(cx).entities_in_folder(&select);
                        this.selected_folder = None;
                        Session::global(cx).update(cx, |session, cx| session.set_selection(contents, cx));
                    }),
                    Some(tr("Selects the entities in this folder and in its subfolders.")),
                )));
                items.push(None);
                items.push(Some(("rename", tr("Rename"), true, Rc::new(move |this, _, _| this.folder_rename_request = Some(rename.clone())), None)));
                items.push(Some((
                    "trash",
                    tr("Delete Folder"),
                    true,
                    Rc::new(move |this, _, cx| {
                        let deleted = Session::global(cx).update(cx, |session, cx| session.delete_folder(&delete, cx));
                        this.selected_folder = None;
                        if let Err(err) = deleted {
                            crate::toasts::Toast::error(tr("Cannot delete the folder")).text(format!("{err:#}")).show(cx);
                        }
                    }),
                    Some(tr("The folder goes away; what was inside moves up one level. No entity is deleted.")),
                )));
            }
            MenuTarget::Empty => {
                items.push(Some((
                    "folder",
                    tr("New Folder"),
                    true,
                    Rc::new(|this, _, cx| {
                        let path = Session::global(cx).update(cx, |session, cx| session.new_folder(None, Vec::new(), cx));
                        this.folder_rename_request = Some(path);
                    }),
                    None,
                )));
                items.push(Some(("open", tr("Paste"), can_paste, command("edit.paste"), None)));
            }
        }

        items
    }
}

/// What the rows look like now, besides what they say.
struct Look {
    selection: Rc<Vec<u64>>,
    renaming: Option<(u64, Entity<InputState>)>,
    reveal: Option<Reveal>,
    instance: Option<u64>,
    /// The level is the root of the tree.
    rooted: bool,
    lines: bool,
}

impl OutlinerPanel {
    fn row(&self, rows: &Arc<Vec<TreeRow>>, index: usize, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let Look { selection, renaming, reveal, instance, rooted, lines } = look;
        let Some(row) = rows.get(index) else { return div().h(px(ROW)).into_any_element() };
        let id = row.id;
        let folder = row.folder.clone();
        let is_folder = folder.is_some();
        let is_selected = match &folder {
            Some(path) => self.selected_folder.as_ref() == Some(path),
            // One of its objects, chosen in Details: the instance is what is selected.
            None => selection.contains(&id) || *instance == Some(id),
        };
        let is_primary = folder.is_some() || selection.last() == Some(&id) || *instance == Some(id);
        let icon = row_icon(row, cx);
        let collapsed = self.collapsed.contains(&id);
        let (drag_entities, drag_folders) = match &folder {
            Some(path) => (Vec::new(), vec![path.clone()]),
            None => (if is_selected { selection.to_vec() } else { vec![id] }, Vec::new()),
        };
        let drag_label: SharedString = if drag_entities.len() > 1 {
            trf("{count} entities", &[("count", &drag_entities.len())]).into()
        } else {
            row.label.clone().into()
        };
        let label: AnyElement = match renaming {
            Some((renamed, input)) if *renamed == id => {
                div().flex_1().child(Input::new(input).xsmall()).into_any_element()
            }
            _ => div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        // An instance of an actor stands out among the objects of the level.
                        .when(row.actor.is_some() && !is_selected, |name| name.text_color(rgb(crate::icons::ACTOR_NAME_COLOR)))
                        .when(row.away, |name| name.opacity(0.5))
                        .child(row.label.clone()),
                )
                // The Tarsia script, in view: whoever runs it is recognized at once.
                .when_some(row.script.clone(), |this, script| {
                    let name = script.rsplit('/').next().unwrap_or(&script).trim_end_matches(".ox").to_owned();
                    this.child(
                        div()
                            .id(("outliner-script", id))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1()
                            .rounded(px(3.))
                            .bg(ui::with_alpha(crate::icons::SCRIPT_COLOR, 0.14))
                            .text_xs()
                            .text_color(rgb(crate::icons::SCRIPT_COLOR))
                            .child(crate::icons::icon("script", crate::icons::SCRIPT_COLOR, 11.))
                            .child(name)
                            .tooltip(ui::tooltip(trf("Runs the Tarsia script {script}", &[("script", &script)]))),
                    )
                })
                .into_any_element(),
        };
        let depth = row.depth + usize::from(*rooted);
        let row_guides = if *rooted { &row.guides[..] } else { &row.guides[row.guides.len().min(1)..] };
        let guides = if *lines { tree_guides(depth, row.has_children, row.is_last, row_guides) } else { Vec::new() };
        div()
            .id(("outliner-row", id))
            .relative()
            // What is under it, the empty space, is not clicked with it.
            .block_mouse_except_scroll()
            .flex()
            .items_center()
            .h(px(ROW))
            .pl(px(6. + depth as f32 * INDENT))
            .pr_2()
            .text_sm()
            .cursor_pointer()
            .when(is_selected, |style| {
                style.bg(rgb(if is_primary { ui::SELECTED } else { 0x1f4670 })).text_color(rgb(0xffffff))
            })
            .when(!is_selected, |style| style.hover(|style| style.bg(rgb(ui::ROW_HOVER))))
            .children(guides)
            .child(
                div()
                    .id(("outliner-toggle", id))
                    .w(px(14.))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .when(row.has_children, |toggle| {
                        toggle.child(if collapsed { "▶" } else { "▼" }).on_click(cx.listener(
                            move |this, _, _, cx| {
                                if !this.collapsed.remove(&id) {
                                    this.collapsed.insert(id);
                                }
                                cx.stop_propagation();
                                cx.notify();
                            },
                        ))
                    }),
            )
            .when_some(folder.clone(), |this, _| {
                this.child(
                    div()
                        .id(("outliner-folder-icon", id))
                        .mr(px(6.))
                        .flex()
                        .items_center()
                        .child(crate::icons::icon(if collapsed || !row.has_children { "folder" } else { "folder-open" }, FOLDER_COLOR, 14.))
                        .tooltip(ui::tooltip(tr("Folder: only for keeping the level tidy, it does not change the game"))),
                )
            })
            .when(folder.is_none(), |this| this.child({
                let kind = row.icon;
                let tip: Vec<String> =
                    std::iter::once(kind).chain(row.extras.iter().copied()).map(|k| tr(k.label()).to_string()).collect();
                let tip = match &row.actor {
                    Some(actor) => crate::actors::describe(actor, cx).to_string(),
                    None => tip.join(" · "),
                };
                div()
                    .id(("outliner-icon", id))
                    .mr(px(6.))
                    .flex()
                    .items_center()
                    .child(crate::icons::icon(icon, kind.color(), 14.))
                    .when(row.away, |icon| icon.opacity(0.5))
                    .tooltip(ui::tooltip(if row.away { format!("{tip} · {}", tr("Not loaded: it is far from the camera. Select it to load it.")) } else { tip }))
            }))
            .child(label)
            // Badges of the entity's other types (a cube with a sound).
            .children(row.extras.iter().map(|extra| {
                div().ml_1().flex().items_center().opacity(0.8).child(crate::icons::icon(extra.svg_name(), extra.color(), 11.))
            }))
            .on_click(cx.listener({
                let (folder, rows) = (folder.clone(), rows.clone());
                move |this, event: &gpui::ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if let Some(path) = &folder {
                    if event.click_count() >= 2 {
                        this.begin_folder_rename(path.clone(), window, cx);
                    } else {
                        this.select_folder(Some(path.clone()), cx);
                    }
                    return;
                }
                this.selected_folder = None;
                if event.click_count() >= 2 {
                    this.begin_rename(id, window, cx);
                    return;
                }
                let modifiers = event.modifiers();
                let session = Session::global(cx);
                let current = session.read(cx).selection.clone();
                let order: Vec<u64> = if modifiers.shift { rows.iter().filter(|row| row.folder.is_none()).map(|row| row.id).collect() } else { Vec::new() };
                let selection = click_selection(&current, &order, id, this.anchor, modifiers.control, modifiers.shift);
                if !modifiers.shift {
                    this.anchor = Some(id);
                }
                session.update(cx, |session, cx| session.set_selection(selection, cx));
            }}))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let target = match &folder {
                        Some(path) => MenuTarget::Folder(path.clone()),
                        None => MenuTarget::Entity(id),
                    };
                    move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_menu(event.position, target.clone(), window, cx);
                    }
                }),
            )
            .on_drag(
                OutlinerDrag {
                    entities: drag_entities,
                    folders: drag_folders,
                    label: drag_label,
                },
                |drag: &OutlinerDrag, _, _, cx| cx.new(|_| DragPreview(drag.label.clone())),
            )
            .drag_over::<OutlinerDrag>(|style, _, _, _| style.bg(rgb(0x2f5f3f)))
            .on_drop(cx.listener(move |this, drag: &OutlinerDrag, window, cx| {
                window.focus(&this.focus, cx);
                drop_on(this, drag, folder.clone(), Some(id), cx);
            }))
            .children(reveal.filter(|reveal| !is_folder && reveal.entity == id).map(|reveal| ui::flash("outliner-flash", reveal.serial)))
            .into_any_element()
    }
}

/// How many of the entity's assets the menu lists.
const MENU_ASSETS: usize = 5;

panel_presentation!(OutlinerPanel, PanelKind::Outliner);

impl BasePanel for OutlinerPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Outliner.name()
    }
}

impl Render for OutlinerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Text boxes are created for one window.
        let window_id = window.window_handle().window_id();
        if self.inputs_window != Some(window_id) {
            self.inputs_window = Some(window_id);
            self.search = None;
            self.renaming = None;
        }
        if self.search.is_none() {
            let input = cx.new(|cx| {
                let mut input = InputState::new(window, cx);
                input.set_placeholder(tr("Search…"), window, cx);
                input
            });
            let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.search = Some((input, subscription));
        }
        if let Some(text) = self.pending_filter.take()
            && let Some((input, _)) = &self.search
        {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        if let Some(entity) = self.rename_request.take() {
            self.begin_rename(entity, window, cx);
        }
        if let Some(path) = self.folder_rename_request.take() {
            self.begin_folder_rename(path, window, cx);
        }

        let session = Session::global(cx);
        let filter = self.filter(cx);
        let selection: Rc<Vec<u64>> = {
            let state = session.read(cx);
            // A row still to bring into view may have arrived since the request
            // (an entity just created): its parents open now.
            if let Some(reveal) = self.reveal.filter(|reveal| reveal.scroll) {
                self.expand_to(reveal.entity, state);
            }
            state.selection.clone().into()
        };
        let Made { rows, count, loaded } = self.rows(filter, cx);
        let lines = crate::settings::Settings::global(cx).outliner_tree_lines;
        let level_row = level_row(self.level_collapsed, lines, !rows.is_empty(), cx);
        // The level is the root of the tree: every row hangs one step under it.
        let rooted = level_row.is_some();
        let rows = if rooted && self.level_collapsed { Arc::default() } else { rows };
        // A chosen folder that no longer exists (renamed from outside, undo).
        if self.selected_folder.as_ref().is_some_and(|path| !rows.iter().any(|row| row.folder.as_ref() == Some(path))) {
            self.selected_folder = None;
        }
        // Selected entities clear the folder choice.
        if !selection.is_empty() {
            self.selected_folder = None;
        }
        // A revealed entity: scroll its row into view once.
        if let Some(reveal) = self.reveal.filter(|reveal| reveal.scroll)
            && let Some(index) = rows.iter().position(|row| row.folder.is_none() && row.id == reveal.entity)
        {
            // Its pinned parents would cover it: they come into view above it.
            let pinned = if crate::settings::Settings::global(cx).outliner_sticky_parents { sticky_chain(&rows, index).len() } else { 0 };
            self.scroll.scroll_to_item_with_offset(index, ScrollStrategy::Center, pinned);
            self.reveal = Some(Reveal { scroll: false, ..reveal });
        }
        let reveal = self.reveal.filter(|reveal| reveal.flash);
        // The open parents of the first row in view stay pinned at the top
        // while their children scroll under them (as VS Code's sticky scroll).
        let pin = crate::settings::Settings::global(cx).outliner_sticky_parents;
        let sticky: Vec<StickyRow> = (if pin { sticky_chain(&rows, self.top_row()) } else { Vec::new() })
            .into_iter()
            .map(|index| {
                let row = &rows[index];
                StickyRow { index, depth: row.depth + usize::from(rooted), label: row.label.clone(), icon: row_icon(row, cx), color: row.icon.color(), folder: row.folder.is_some() }
            })
            .collect();
        let renaming = self.renaming.as_ref().map(|(id, input, _)| (*id, input.clone()));

        let instance = Session::global(cx).read(cx).details.as_ref().and_then(|details| details.components.actor.as_ref()).map(|tree| tree.root);
        let look = Look { selection, renaming, reveal, instance, rooted, lines };
        let list = uniform_list(
            "outliner-rows",
            rows.len() + BLANK_ROWS,
            cx.processor({
                let rows = rows.clone();
                move |this, range: std::ops::Range<usize>, _, cx| range.map(|index| this.row(&rows, index, &look, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();

        let search = self.search.as_ref().map(|(input, _)| input.clone()).expect("created above");
        let menu = self.menu.as_ref().map(ContextMenu::render);

        div()
            .track_focus(&self.focus)
            .key_context("Outliner")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(ui::PANEL_BG))
            .text_color(rgb(ui::TEXT))
            .child(bounds_tracker(PanelKind::Outliner))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .bg(rgb(ui::HEADER_BG))
                    .border_b_1()
                    .border_color(rgb(ui::BORDER))
                    .child(div().flex_1().child(Input::new(&search).xsmall()))
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(if loaded < count {
                        trf("{loaded} of {count} loaded", &[("loaded", &super::large_world::grouped(loaded)), ("count", &super::large_world::grouped(count))])
                    } else {
                        trf("{count} entities", &[("count", &count)])
                    }))
                    .child(
                        ui::icon_button("outliner-tree-lines", "tree-lines", None, lines, |_, _, cx| {
                            crate::settings::update(cx, |settings| settings.outliner_tree_lines ^= true);
                        })
                        .tooltip(ui::tooltip(if lines { tr("Hide the tree lines") } else { tr("Show the tree lines") })),
                    )
                    .child(
                        ui::icon_button("outliner-sticky-parents", "sticky-parents", None, pin, |_, _, cx| {
                            crate::settings::update(cx, |settings| settings.outliner_sticky_parents ^= true);
                        })
                        .tooltip(ui::tooltip(if pin {
                            tr("Stop pinning the open parents at the top while scrolling")
                        } else {
                            tr("Pin the open parents at the top while scrolling")
                        })),
                    ),
            )
            // The level stays in view, out of the rows that scroll.
            .children(level_row)
            .child(
                div().relative().flex_1().min_h(px(0.)).flex().flex_col().child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        // Click in the empty space: no selection; drop in the empty
                        // space: the dragged rows become roots.
                        .child(
                            div()
                                .id("outliner-empty")
                                .absolute()
                                .inset_0()
                                .on_click(cx.listener(|this, _, _, cx| this.select_folder(None, cx)))
                                .drag_over::<OutlinerDrag>(|style, _, _, _| style.bg(rgb(0x2a3a2e)))
                                .on_drop(cx.listener(|this, drag: &OutlinerDrag, window, cx| {
                                    window.focus(&this.focus, cx);
                                    drop_on(this, drag, None, None, cx);
                                })),
                        )
                        .child(list)
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| this.open_menu(event.position, MenuTarget::Empty, window, cx)),
                        )
                        .vertical_scrollbar(&self.scroll),
                )
                .when(!sticky.is_empty(), |this| this.child(sticky_rows(sticky, cx))),
            )
            .children(menu)
    }
}

/// The entries about actors in the menu of an object.
fn actor_items(entity: u64, cx: &App) -> Vec<Option<MenuItem>> {
    let session = Session::global(cx).read(cx);
    let actor = session.entities.iter().find(|row| row.id == entity).and_then(|row| row.actor.clone());
    let can_edit = !session.playing;
    let run = |id: &'static str| -> MenuRun {
        Rc::new(move |_, _, cx| {
            actions::run(id, cx);
        })
    };
    let Some(actor) = actor else {
        return vec![Some((
            "actor",
            tr("Create Actor…"),
            can_edit,
            run("edit.create_actor"),
            Some(tr("Makes an actor of the selected objects: place it many times, and change them all at once.")),
        ))];
    };
    let name = crate::actors::label(&actor).to_owned();
    let mut items: Vec<Option<MenuItem>> = Vec::new();
    if oxide_protocol::actors::is_actor_file(&actor) {
        let path = actor.clone();
        items.push(Some((
            "actor",
            trf("Edit {name}", &[("name", &name)]).into(),
            true,
            Rc::new(move |_, _, cx| crate::asset_actions::open_asset(&path, cx)),
            Some(tr("Opens the actor: what you change there changes all its copies, in every level.")),
        )));
    }
    if let Some((_, place)) = crate::actors::declared(&actor, cx) {
        let actor = actor.clone();
        items.push(Some(("code", tr("Open Source"), true, Rc::new(move |_, _, cx| crate::actors::edit(&actor, cx)), Some(place))));
    }
    let base = actor.clone();
    items.push(Some((
        "duplicate",
        tr("Create Variant"),
        true,
        Rc::new(move |_, _, cx| {
            let made = crate::actors::create_variant(&base, cx);
            crate::asset_actions::report(made, tr("Cannot create the variant"), cx);
        }),
        Some(tr("A new actor that follows this one, except for what you change in it.")),
    )));
    items.push(Some((
        "actor",
        tr("Create Actor from This…"),
        can_edit,
        run("edit.create_actor"),
        Some(tr("Makes a variant with what this copy changes.")),
    )));
    if oxide_protocol::actors::is_actor_file(&actor) {
        items.push(Some((
            "actor-apply",
            trf("Apply Changes to {name}", &[("name", &name)]).into(),
            can_edit,
            run("edit.apply_actor"),
            Some(tr("What this copy changes becomes the actor's: all its copies get it, in every level.")),
        )));
    }
    items.push(Some((
        "reset-default",
        tr("Reset All Changes"),
        can_edit,
        Rc::new(move |_, _, cx| Session::global(cx).update(cx, |session, cx| session.reset_actor(entity, None, cx))),
        Some(trf("This copy goes back to what {name} says.", &[("name", &name)]).into()),
    )));
    items.push(Some((
        "unpack",
        tr("Unpack Actor"),
        can_edit,
        run("edit.unpack_actor"),
        Some(tr("Turns this copy into ordinary objects, which do not follow the actor any more.")),
    )));
    items
}

/// A parent pinned at the top of the Outliner while its children scroll.
struct StickyRow {
    /// Its place among the rows.
    index: usize,
    depth: usize,
    label: String,
    icon: &'static str,
    color: u32,
    folder: bool,
}

/// The icon of a row: an instance has the one of its actor.
fn row_icon(row: &TreeRow, cx: &App) -> &'static str {
    match &row.actor {
        Some(actor) => crate::actors::icon(actor, cx),
        None => row.icon.svg_name(),
    }
}

/// The rows to pin above the row `top`: its ancestors, from the outermost,
/// that is the nearest row above with a smaller depth, and so on.
pub fn sticky_chain(rows: &[TreeRow], top: usize) -> Vec<usize> {
    let Some(mut depth) = rows.get(top).map(|row| row.depth) else { return Vec::new() };
    let mut chain = Vec::new();
    for index in (0..top).rev() {
        if depth == 0 {
            break;
        }
        if rows[index].depth < depth {
            depth = rows[index].depth;
            chain.push(index);
        }
    }
    chain.reverse();
    chain
}

/// The pinned parents, over the top of the rows: a click brings the parent
/// back into view.
fn sticky_rows(rows: Vec<StickyRow>, cx: &mut Context<OutlinerPanel>) -> AnyElement {
    let last = rows.len() - 1;
    // Clicked, a parent goes to the top under its own pinned parents.
    let above: Vec<usize> = (0..rows.len()).collect();
    div()
        .absolute()
        .top_0()
        .left_0()
        .right(px(8.))
        .flex()
        .flex_col()
        .bg(rgb(ui::PANEL_BG))
        .shadow_md()
        .children(rows.into_iter().enumerate().map(|(position, row)| {
            let id = row.index;
            let index = row.index.saturating_sub(above[position]);
            let icon: AnyElement = if row.folder {
                crate::icons::icon("folder-open", FOLDER_COLOR, 14.).into_any_element()
            } else {
                crate::icons::icon(row.icon, row.color, 14.).into_any_element()
            };
            div()
                .id(("outliner-sticky", id))
                .flex()
                .items_center()
                .h(px(ROW))
                .pl(px(6. + row.depth as f32 * INDENT))
                .pr_2()
                .text_sm()
                .cursor_pointer()
                .when(position == last, |this| this.border_b_1().border_color(rgb(ui::BORDER)))
                .hover(|style| style.bg(rgb(ui::ROW_HOVER)))
                .child(div().w(px(INDENT)).flex_none().text_xs().text_color(rgb(ui::TEXT_DIM)).child("▼"))
                .child(div().mr(px(6.)).flex().items_center().child(icon))
                .child(div().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(row.label))
                .tooltip(ui::tooltip(tr("Scroll to this parent")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.scroll.scroll_to_item_strict(index, ScrollStrategy::Top);
                    cx.notify();
                }))
        }))
        .into_any_element()
}

/// The first row: the open level, root of the tree, bold in the colour of
/// levels, with a button that opens its Level Settings (the World Settings of
/// another engine). It lines up with the rows under it: fold, icon, name.
fn level_row(collapsed: bool, lines: bool, has_rows: bool, cx: &mut Context<OutlinerPanel>) -> Option<AnyElement> {
    let name = super::level_settings::level_name(cx)?;
    let color = crate::icons::SCENE_COLOR;
    Some(
        div()
            .id("outliner-level")
            .relative()
            .flex()
            .items_center()
            .min_h(px(30.))
            .py(px(3.))
            .pl(px(6.))
            .pr_3()
            .text_sm()
            // The level's line, from its fold down to the rows under it.
            .when(lines && has_rows && !collapsed, |this| {
                this.child(div().absolute().top(px(21.)).bottom_0().left(px(6. + INDENT / 2.)).w(px(1.)).bg(rgb(GUIDE_COLOR)))
            })
            .child(
                div()
                    .id("outliner-level-toggle")
                    .w(px(INDENT))
                    .flex_none()
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .when(has_rows, |toggle| {
                        toggle.child(if collapsed { "▶" } else { "▼" }).on_click(cx.listener(|this, _, _, cx| {
                            this.level_collapsed ^= true;
                            cx.stop_propagation();
                            cx.notify();
                        }))
                    }),
            )
            .child(div().mr(px(6.)).flex().items_center().child(crate::icons::icon("scene", color, 14.)))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(rgb(color))
                    .child(trf("Level: {name}", &[("name", &name)])),
            )
            .child(
                div()
                    .id("outliner-level-settings")
                    .ml_2()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(3.))
                    // Outlined, as a secondary button: it does not weigh more than the level's name.
                    .border_1()
                    .border_color(rgb(0x5a5a5a))
                    .hover(|style| style.bg(rgb(0x3a3a3a)).border_color(rgb(0x7a7a7a)))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(rgb(ui::TEXT))
                    .child(crate::icons::icon("level-settings", ui::TEXT, 12.))
                    .child(tr("Level Settings"))
                    .tooltip(ui::tooltip(tr("Open Level Settings: the level's music and what runs in it")))
                    .on_click(|_, _, cx| super::level_settings::show(cx)),
            )
            .into_any_element(),
    )
}

/// Drop of dragged rows: on a folder the entities go into it and the
/// folders end up inside it; on an entity the entities become its children;
/// in the empty space everything goes back to the top.
fn drop_on(this: &mut OutlinerPanel, drag: &OutlinerDrag, folder: Option<String>, row: Option<u64>, cx: &mut Context<OutlinerPanel>) {
    let session = Session::global(cx);
    let target_folder = folder.clone();
    let mut failed = None;
    for path in &drag.folders {
        if Some(path) == target_folder.as_ref() {
            continue;
        }
        if folder.is_none() && row.is_some() {
            // A folder does not go inside an entity.
            continue;
        }
        let moved = session.update(cx, |session, cx| session.reparent_folder(path, target_folder.as_deref(), cx));
        match moved {
            Ok(to) if this.selected_folder.as_ref() == Some(path) => this.selected_folder = Some(to),
            Ok(_) => {}
            Err(err) => failed = Some(err),
        }
    }
    if let Some(err) = failed {
        crate::toasts::Toast::error(tr("Cannot move the folder")).text(format!("{err:#}")).show(cx);
    }
    if drag.entities.is_empty() {
        return;
    }
    let entities = drag.entities.clone();
    match (folder, row) {
        (Some(path), _) => session.update(cx, |session, cx| session.move_to_folder(entities, Some(path), cx)),
        (None, Some(parent)) => {
            let entities: Vec<u64> = entities.into_iter().filter(|entity| *entity != parent).collect();
            session.update(cx, |session, cx| session.reparent(entities, Some(parent), cx))
        }
        (None, None) => session.update(cx, |session, cx| session.move_to_folder(entities, None, cx)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Above the first row in view are pinned its open parents, outermost first.
    #[test]
    fn sticky_rows_are_the_ancestors_of_the_top_row() {
        let tree = |depth: usize| TreeRow {
            id: 0,
            label: String::new(),
            depth,
            has_children: false,
            is_last: false,
            guides: Vec::new(),
            icon: crate::icons::EntityIcon::Empty,
            extras: Vec::new(),
            script: None,
            actor: None,
            folder: None,
            away: false,
        };
        // 0 House, 1 Wall, 2 Window, 3 Pane, 4 Door, 5 Garden
        let rows: Vec<TreeRow> = [0, 1, 2, 3, 1, 0].into_iter().map(tree).collect();
        assert_eq!(sticky_chain(&rows, 0), Vec::<usize>::new());
        assert_eq!(sticky_chain(&rows, 3), vec![0, 1, 2]);
        assert_eq!(sticky_chain(&rows, 4), vec![0]);
        assert_eq!(sticky_chain(&rows, 5), Vec::<usize>::new());
        assert_eq!(sticky_chain(&rows, 9), Vec::<usize>::new());
    }

    fn row(id: u64, name: &str, parent: Option<u64>) -> EntityRow {
        EntityRow {
            id,
            name: Some(name.into()),
            parent,
            kinds: Vec::new(),
            script: None,
            actor: None,
            folder: None,
            away: false,
        }
    }

    fn tree(entities: &[EntityRow], folders: &BTreeSet<String>, collapsed: &HashSet<u64>, filter: &str) -> Vec<TreeRow> {
        flatten(&entities.iter().collect::<Vec<_>>(), folders, collapsed, filter)
    }

    fn in_folder(id: u64, name: &str, folder: &str) -> EntityRow {
        EntityRow { folder: Some(folder.into()), ..row(id, name, None) }
    }

    #[test]
    fn folders_come_first_and_hold_roots() {
        let entities = vec![
            row(1, "Cube", None),
            in_folder(2, "Guard", "Enemies/Guards"),
            in_folder(3, "Hunter", "Enemies"),
            row(4, "Arm", Some(2)),
        ];
        let folders: BTreeSet<String> = ["Enemies", "Enemies/Guards", "Empty"].map(String::from).into();
        let rows = tree(&entities, &folders, &HashSet::new(), "");
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth, r.folder.is_some())).collect();
        assert_eq!(
            view,
            [
                ("Empty", 0, true),
                ("Enemies", 0, true),
                ("Guards", 1, true),
                ("Guard", 2, false),
                ("Arm", 3, false),
                ("Hunter", 1, false),
                ("Cube", 0, false),
            ]
        );
        // A closed folder hides its content; the filter opens and keeps the folders that are needed.
        let closed = tree(&entities, &folders, &HashSet::from([crate::folders::row_id("Enemies")]), "");
        assert_eq!(closed.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Empty", "Enemies", "Cube"]);
        let found = tree(&entities, &folders, &HashSet::from([crate::folders::row_id("Enemies")]), "arm");
        assert_eq!(found.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Enemies", "Guards", "Guard", "Arm"]);
    }

    #[test]
    fn builds_a_sorted_tree() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(3, "Ground", None), row(4, "Arm", Some(1))];
        let rows = tree(&entities, &BTreeSet::new(), &HashSet::new(), "");
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth)).collect();
        assert_eq!(view, [("Cube", 0), ("Antenna", 1), ("Arm", 1), ("Ground", 0)]);
        assert!(rows[0].has_children);
    }

    #[test]
    fn collapsed_nodes_hide_children_and_orphans_become_roots() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(5, "Orphan", Some(99))];
        let rows = tree(&entities, &BTreeSet::new(), &HashSet::from([1]), "");
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth)).collect();
        assert_eq!(view, [("Cube", 0), ("Orphan", 0)]);
    }

    #[test]
    fn filter_keeps_matches_and_their_ancestors() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(3, "Ground", None)];
        // Even if the cube is closed, the child that was found is shown.
        let rows = tree(&entities, &BTreeSet::new(), &HashSet::from([1]), "ANT");
        let view: Vec<_> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(view, ["Cube", "Antenna"]);
    }

    #[test]
    fn click_selection_rules() {
        let rows = [1, 2, 3, 4];
        assert_eq!(click_selection(&[1], &rows, 3, Some(1), false, false), vec![3]);
        assert_eq!(click_selection(&[1], &rows, 3, Some(1), true, false), vec![1, 3]);
        assert_eq!(click_selection(&[1, 3], &rows, 3, Some(1), true, false), vec![1]);
        assert_eq!(click_selection(&[2], &rows, 4, Some(2), false, true), vec![2, 3, 4]);
        assert_eq!(click_selection(&[4], &rows, 1, Some(4), false, true), vec![2, 3, 4, 1]);
    }

    /// A hundred thousand objects, most of them not loaded.
    #[test]
    fn a_large_level_makes_its_rows_in_time() {
        let entities: Vec<EntityRow> = (0..100_000)
            .map(|id| EntityRow { away: id % 10 != 0, folder: Some(format!("District {}/Block {}", id % 20, id % 300)), ..row(id, &format!("House {}", (id * 7919) % 100_000), None) })
            .collect();
        let from = RowsFrom { entities: Arc::new(entities), empty_folders: BTreeSet::new(), collapsed: HashSet::new(), filter: String::new() };
        let begun = std::time::Instant::now();
        let made = from.make();
        let took = begun.elapsed();
        assert_eq!((made.count, made.loaded), (100_000, 10_000));
        assert_eq!(made.rows.len(), 100_000 + 20 + 300);
        println!("rows of 100,000 objects: {took:?}");
        assert!(took.as_secs_f32() < 5.0, "{took:?}");
    }
}
