//! Outliner: la gerarchia delle entità (genitori e figli di Bevy, da `ChildOf`).
//!
//! - Ricerca per nome: restano le entità trovate e i loro antenati.
//! - Selezione multipla: Ctrl+click aggiunge o toglie, Shift+click seleziona
//!   un intervallo.
//! - Trascinando righe su un'altra riga si cambia genitore; nel vuoto in
//!   fondo diventano radici. I fratelli sono in ordine di nome, come in Unreal.
//! - F2 o doppio click rinomina; il tasto destro apre il menu contestuale.

use super::{PanelKind, Panels, bounds_tracker, panel_presentation};
use crate::actions;
use crate::brp::{EntityRow, entity_label};
use crate::i18n::{tr, trf};
use crate::session::Session;
use crate::ui;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, MouseButton, MouseDownEvent, Pixels, Point,
    Render, ScrollHandle, SharedString, Subscription, Window, WindowId, anchored, deferred, div, prelude::*, px, rgb,
};
use gpui_component::Sizable as _;
use gpui_component::dock::BasePanel;
use gpui_component::input::{Input, InputEvent, InputState};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

/// Righe trascinate nell'Outliner.
#[derive(Clone)]
pub struct OutlinerDrag {
    entities: Vec<u64>,
    /// Cartelle trascinate (percorsi).
    folders: Vec<String>,
    label: SharedString,
}

/// Su che cosa si è aperto il menu contestuale.
#[derive(Clone, Debug, PartialEq)]
enum MenuTarget {
    Empty,
    Entity(u64),
    Folder(String),
}

/// Il colore delle cartelle, come in Unreal.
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
    /// Testo di ricerca impostato da fuori (controllo esterno), applicato al
    /// prossimo disegno.
    pending_filter: Option<String>,
    /// La finestra in cui sono state create le caselle di testo.
    inputs_window: Option<WindowId>,
    /// Rinomina in corso: entità e casella.
    renaming: Option<(u64, Entity<InputState>, Subscription)>,
    /// Rinomina chiesta (F2) ma non ancora iniziata: serve una finestra.
    rename_request: Option<u64>,
    /// Punto di partenza di Shift+click.
    anchor: Option<u64>,
    /// Menu contestuale aperto: posizione e riga su cui si è cliccato.
    menu: Option<(Point<Pixels>, MenuTarget)>,
    /// La cartella scelta (le cartelle non sono entità: si selezionano qui).
    selected_folder: Option<String>,
    /// Rinomina di una cartella chiesta ma non ancora iniziata.
    folder_rename_request: Option<String>,
    scroll: ScrollHandle,
    /// An entity to bring into view and blink, with the serial of the
    /// request; `bool`: still to scroll to.
    reveal: Option<(u64, u64, bool)>,
}

/// Una riga dell'albero, già nell'ordine di visualizzazione.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeRow {
    pub id: u64,
    pub label: String,
    pub depth: usize,
    pub has_children: bool,
    /// Ultimo fra i fratelli visibili: la linea guida si chiude a gomito.
    pub is_last: bool,
    /// Per ogni livello sopra il genitore: se la linea verticale continua
    /// (l'antenato a quel livello ha altri fratelli sotto).
    pub guides: Vec<bool>,
    pub icon: crate::icons::EntityIcon,
    /// Gli altri tipi dell'entità (suono, particelle…), come badge.
    pub extras: Vec<crate::icons::EntityIcon>,
    /// Lo script Tarsia che l'entità esegue, accanto al nome.
    pub script: Option<String>,
    /// Una cartella dell'Outliner (il suo percorso) invece di un'entità.
    pub folder: Option<String>,
}

/// Il genitore di una riga dell'albero.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Parent {
    Root,
    Entity(u64),
    Folder(String),
}

/// Un nodo dell'albero: una cartella o un'entità.
#[derive(Clone, Copy)]
enum Node<'a> {
    Folder(&'a str),
    Entity(&'a EntityRow),
}

/// Appiattisce la gerarchia in righe, saltando i figli dei nodi chiusi.
/// In cima e dentro ogni cartella prima le cartelle, poi le entità, in ordine
/// di nome; un genitore che non è nella lista (per esempio un'entità
/// dell'editor) rende il figlio una radice. Le radici stanno nella loro
/// cartella (`folders` sono tutte le cartelle, comprese quelle vuote). Con un
/// filtro restano le entità il cui nome lo contiene, con i loro antenati e le
/// cartelle che le contengono, tutto aperto.
pub fn flatten(entities: &[EntityRow], folders: &BTreeSet<String>, collapsed: &HashSet<u64>, filter: &str) -> Vec<TreeRow> {
    let ids: HashSet<u64> = entities.iter().map(|row| row.id).collect();
    let label = |row: &EntityRow| row.name.clone().unwrap_or_else(|| entity_label(row.id));
    let parent_of = |row: &EntityRow| match row.parent.filter(|parent| ids.contains(parent)) {
        Some(parent) => Parent::Entity(parent),
        None => row.folder.clone().map_or(Parent::Root, Parent::Folder),
    };
    let mut children: HashMap<Parent, Vec<Node>> = HashMap::new();
    for folder in folders {
        let parent = crate::folders::parent(folder).map_or(Parent::Root, |parent| Parent::Folder(parent.to_owned()));
        children.entry(parent).or_default().push(Node::Folder(folder));
    }
    for row in entities {
        children.entry(parent_of(row)).or_default().push(Node::Entity(row));
    }
    for siblings in children.values_mut() {
        siblings.sort_by(|a, b| match (a, b) {
            (Node::Folder(a), Node::Folder(b)) => crate::folders::natural_cmp(a, b),
            (Node::Folder(_), Node::Entity(_)) => std::cmp::Ordering::Less,
            (Node::Entity(_), Node::Folder(_)) => std::cmp::Ordering::Greater,
            (Node::Entity(a), Node::Entity(b)) => crate::folders::natural_cmp(&label(a), &label(b)).then(a.id.cmp(&b.id)),
        });
    }

    // Con un filtro: le entità trovate, i loro antenati e le loro cartelle.
    let filter = filter.trim().to_lowercase();
    let visible: Option<(HashSet<u64>, HashSet<String>)> = (!filter.is_empty()).then(|| {
        let rows: HashMap<u64, &EntityRow> = entities.iter().map(|row| (row.id, row)).collect();
        let mut shown = HashSet::new();
        let mut shown_folders = HashSet::new();
        for row in entities.iter().filter(|row| label(row).to_lowercase().contains(&filter)) {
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

    // (nodo, profondità, ultimo fra i fratelli, linee guida)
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
                folder: Some(path.to_owned()),
            },
            Node::Entity(row) => TreeRow {
                id,
                label: label(row),
                depth,
                has_children,
                is_last,
                guides: guides.clone(),
                icon: crate::icons::classify(&row.kinds, has_children),
                // Lo script ha la sua etichetta accanto al nome, non un badge.
                extras: crate::icons::extras(&row.kinds, crate::icons::classify(&row.kinds, has_children))
                    .into_iter()
                    .filter(|kind| *kind != crate::icons::EntityIcon::Script || row.script.is_none())
                    .collect(),
                script: row.script.clone(),
                folder: None,
            },
        });
        if visible.is_some() || !collapsed.contains(&id) {
            let count = kids.len();
            // Sotto la radice non ci sono linee verticali da continuare.
            let mut kid_guides = guides;
            if depth >= 1 {
                kid_guides.push(!is_last);
            }
            stack.extend(kids.into_iter().enumerate().rev().map(|(index, kid)| (kid, depth + 1, index + 1 == count, kid_guides.clone())));
        }
    }
    out
}

/// Rientro di un livello dell'albero, in pixel.
pub(super) const INDENT: f32 = 14.;
const GUIDE_COLOR: u32 = 0x686868;

/// Le linee guida di una riga, come nell'Outliner di Unreal: le verticali
/// degli antenati che hanno altri fratelli sotto e il gomito verso la riga.
/// Le colonne sono centrate sul triangolino di ogni livello.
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
    // Verticale del genitore: fino a metà riga se è l'ultimo figlio.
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
    // Il braccio orizzontale arriva al triangolino, o all'icona se non ci sono figli.
    let reach = if has_children { INDENT / 2. - 2. } else { INDENT + 1. };
    out.push(div().absolute().top(px(11.)).left(px(x)).w(px(INDENT / 2. + reach)).h(px(1.)).bg(rgb(GUIDE_COLOR)).into_any_element());
    out
}

/// La selezione dopo un click: Ctrl aggiunge o toglie, Shift prende
/// l'intervallo dall'ancora nell'ordine delle righe.
pub fn click_selection(current: &[u64], rows: &[u64], clicked: u64, anchor: Option<u64>, ctrl: bool, shift: bool) -> Vec<u64> {
    if shift
        && let Some(anchor) = anchor
        && let (Some(from), Some(to)) = (rows.iter().position(|id| *id == anchor), rows.iter().position(|id| *id == clicked))
    {
        let (start, end) = if from <= to { (from, to) } else { (to, from) };
        let mut range: Vec<u64> = rows[start..=end].to_vec();
        // La cliccata diventa la principale (ultima).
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
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            collapsed: HashSet::new(),
            search: None,
            pending_filter: None,
            inputs_window: None,
            renaming: None,
            rename_request: None,
            anchor: None,
            menu: None,
            selected_folder: None,
            folder_rename_request: None,
            scroll: ScrollHandle::new(),
            reveal: None,
        }
    }

    /// Selects an entity, opens its parents, scrolls the Outliner to it and
    /// makes its row blink (a click on an object in the Live panel or in
    /// Level Settings).
    pub fn reveal(entity: u64, cx: &mut App) {
        let session = Session::global(cx);
        session.update(cx, |session, cx| session.select(Some(entity), cx));
        let parents: Vec<u64> = {
            let state = session.read(cx);
            let mut parents = Vec::new();
            let mut current = state.entities.iter().find(|row| row.id == entity).and_then(|row| row.parent);
            while let Some(parent) = current {
                if parents.contains(&parent) {
                    break;
                }
                parents.push(parent);
                current = state.entities.iter().find(|row| row.id == parent).and_then(|row| row.parent);
            }
            parents
        };
        let outliner = cx.global::<Panels>().outliner.clone();
        outliner.update(cx, |outliner, cx| {
            for parent in parents {
                outliner.collapsed.remove(&parent);
            }
            let serial = outliner.reveal.map_or(1, |(_, serial, _)| serial + 1);
            outliner.reveal = Some((entity, serial, true));
            cx.notify();
        });
        if let Some(workspace) = crate::workspace::Workspace::try_global(cx) {
            workspace.update(cx, |workspace, cx| workspace.show_panel(PanelKind::Outliner, cx));
        }
        cx.refresh_windows();
    }

    /// F2: rinomina l'entità principale della selezione, o la cartella scelta.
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

    /// Il filtro di ricerca attuale.
    pub fn filter(&self, cx: &App) -> String {
        self.search.as_ref().map(|(input, _)| input.read(cx).value().to_string()).unwrap_or_default()
    }

    /// Imposta il testo della ricerca (controllo esterno).
    pub fn set_filter(text: String, cx: &mut App) {
        let outliner = cx.global::<Panels>().outliner.clone();
        outliner.update(cx, |outliner, cx| {
            outliner.pending_filter = Some(text);
            cx.notify();
        });
        cx.refresh_windows();
    }

    /// Rinomina una cartella nella sua riga.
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

    /// Sceglie una cartella: le entità selezionate si deselezionano.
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

    fn open_menu(&mut self, position: Point<Pixels>, target: MenuTarget, cx: &mut Context<Self>) {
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
        self.menu = Some((position, target));
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    fn render_menu(&mut self, position: Point<Pixels>, target: MenuTarget, cx: &mut Context<Self>) -> AnyElement {
        type Run = Rc<dyn Fn(&mut OutlinerPanel, &mut Window, &mut Context<OutlinerPanel>)>;
        // (icona, voce, attiva, azione, suggerimento); `None` è un separatore.
        let mut items: Vec<Option<(&'static str, SharedString, bool, Run, Option<SharedString>)>> = Vec::new();
        let command = |id: &'static str| -> Run {
            Rc::new(move |_, _, cx| {
                actions::run(id, cx);
            })
        };
        let session = Session::global(cx).read(cx);
        let has_selection = !session.selection.is_empty();
        let can_paste = session.clipboard.is_some();
        match &target {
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

        let mut list = div()
            .id("outliner-menu")
            .occlude()
            .min_w(px(200.))
            .py_1()
            .bg(rgb(0x262626))
            .border_1()
            .border_color(rgb(0x4a4a4a))
            .rounded(px(4.))
            .shadow_lg()
            .text_sm()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)));
        for (index, item) in items.into_iter().enumerate() {
            let Some((icon, label, enabled, run, tip)) = item else {
                list = list.child(div().my_1().h(px(1.)).bg(rgb(0x3a3a3a)));
                continue;
            };
            let danger = icon == "trash";
            let color = if !enabled { 0x666666 } else if danger { ui::ERROR } else { ui::TEXT };
            list = list.child(
                div()
                    .id(("outliner-menu-item", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(4.))
                    .text_color(rgb(color))
                    .when(enabled, |this| {
                        this.cursor_pointer().hover(|this| this.bg(rgb(if danger { 0x5a2626 } else { ui::SELECTED })).text_color(rgb(0xffffff)))
                    })
                    .child(crate::icons::icon(icon, color, 13.))
                    .child(label)
                    .when_some(tip, |this, tip| this.tooltip(ui::tooltip(tip)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !enabled {
                            return;
                        }
                        this.close_menu(cx);
                        run(this, window, cx);
                        cx.notify();
                    })),
            );
        }
        deferred(anchored().position(position).snap_to_window_with_margin(px(6.)).child(list)).into_any_element()
    }
}

/// Quanti asset dell'entità elenca il menu.
const MENU_ASSETS: usize = 5;

panel_presentation!(OutlinerPanel, PanelKind::Outliner);

impl BasePanel for OutlinerPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Outliner.name()
    }
}

impl Render for OutlinerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Le caselle di testo si creano per una finestra.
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
        let (rows, selection, count) = {
            let state = session.read(cx);
            // The level's settings entity is the Level row, not a row of its own.
            let shown: Vec<EntityRow> = state.entities.iter().filter(|row| !row.kinds.contains(&crate::icons::EntityIcon::LevelSettings)).cloned().collect();
            let count = shown.len();
            (flatten(&shown, &state.all_folders(), &self.collapsed, &filter), state.selection.clone(), count)
        };
        let level_row = level_row(cx);
        // Una cartella scelta che non c'è più (rinominata da fuori, annulla).
        if self.selected_folder.as_ref().is_some_and(|path| !rows.iter().any(|row| row.folder.as_ref() == Some(path))) {
            self.selected_folder = None;
        }
        // Le entità selezionate tolgono la scelta della cartella.
        if !selection.is_empty() {
            self.selected_folder = None;
        }
        let order: Vec<u64> = rows.iter().filter(|row| row.folder.is_none()).map(|row| row.id).collect();
        // A revealed entity: scroll its row into view once, blink it.
        if let Some((entity, serial, true)) = self.reveal
            && let Some(index) = rows.iter().position(|row| row.folder.is_none() && row.id == entity)
        {
            // The Level row comes first.
            let offset = usize::from(super::level_settings::level_name(cx).is_some());
            self.scroll.scroll_to_item(index + offset);
            self.reveal = Some((entity, serial, false));
        }
        let reveal = self.reveal;
        let renaming = self.renaming.as_ref().map(|(id, input, _)| (*id, input.clone()));

        let items: Vec<AnyElement> = rows
            .into_iter()
            .map(|row| {
                let id = row.id;
                let folder = row.folder.clone();
                let is_folder = folder.is_some();
                let is_selected = match &folder {
                    Some(path) => self.selected_folder.as_ref() == Some(path),
                    None => selection.contains(&id),
                };
                let is_primary = folder.is_some() || selection.last() == Some(&id);
                let collapsed = self.collapsed.contains(&id);
                let order = order.clone();
                let (drag_entities, drag_folders) = match &folder {
                    Some(path) => (Vec::new(), vec![path.clone()]),
                    None => (if is_selected { selection.clone() } else { vec![id] }, Vec::new()),
                };
                let drag_label: SharedString = if drag_entities.len() > 1 {
                    trf("{count} entities", &[("count", &drag_entities.len())]).into()
                } else {
                    row.label.clone().into()
                };
                let label: AnyElement = match &renaming {
                    Some((renamed, input)) if *renamed == id => {
                        div().flex_1().child(Input::new(input).xsmall()).into_any_element()
                    }
                    _ => div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().min_w(px(0.)).overflow_hidden().text_ellipsis().whitespace_nowrap().child(row.label.clone()))
                        // Lo script Tarsia, in vista: chi lo esegue si riconosce subito.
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
                let guides = tree_guides(row.depth, row.has_children, row.is_last, &row.guides);
                div()
                    .id(("outliner-row", id))
                    .relative()
                    .flex()
                    .items_center()
                    .min_h(px(22.))
                    .py(px(2.))
                    .pl(px(6. + row.depth as f32 * INDENT))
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
                        let tip = tip.join(" · ");
                        div()
                            .id(("outliner-icon", id))
                            .mr(px(6.))
                            .flex()
                            .items_center()
                            .child(kind.element(14.))
                            .tooltip(ui::tooltip(tip.clone()))
                    }))
                    .child(label)
                    // Badge degli altri tipi dell'entità (un cubo con un suono).
                    .children(row.extras.iter().map(|extra| {
                        div().ml_1().flex().items_center().opacity(0.8).child(crate::icons::icon(extra.svg_name(), extra.color(), 11.))
                    }))
                    .on_click(cx.listener({
                        let folder = folder.clone();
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
                            move |this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_menu(event.position, target.clone(), cx);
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
                    .on_drop(cx.listener(move |this, drag: &OutlinerDrag, _, cx| {
                        drop_on(this, drag, folder.clone(), Some(id), cx);
                    }))
                    .children(reveal.filter(|(entity, _, _)| !is_folder && *entity == id).map(|(_, serial, _)| ui::flash("outliner-flash", serial)))
                    .into_any_element()
            })
            .collect();

        let search = self.search.as_ref().map(|(input, _)| input.clone()).expect("created above");
        let menu = self.menu.clone().map(|(position, target)| self.render_menu(position, target, cx));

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
                    .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("{count} entities", &[("count", &count)]))),
            )
            .child(
                ui::scroll_column("outliner-rows", &self.scroll, |this| this
                    .py_1()
                    .children(level_row)
                    .children(items)
                    // Click nel vuoto: niente selezione; rilascio nel vuoto:
                    // le righe trascinate diventano radici.
                    .child(
                        div()
                            .id("outliner-empty")
                            .min_h(px(60.))
                            .on_click(cx.listener(|this, _, _, cx| this.select_folder(None, cx)))
                            .drag_over::<OutlinerDrag>(|style, _, _, _| style.bg(rgb(0x2f5f3f)))
                            .on_drop(cx.listener(|this, drag: &OutlinerDrag, _, cx| drop_on(this, drag, None, None, cx))),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| this.open_menu(event.position, MenuTarget::Empty, cx)),
                    )),
            )
            .children(menu)
    }
}

/// The first row: the open level, bold in the colour of levels, with a
/// button that opens its Level Settings (the World Settings of Unreal).
fn level_row(cx: &App) -> Option<AnyElement> {
    let name = super::level_settings::level_name(cx)?;
    let color = crate::icons::SCENE_COLOR;
    Some(
        div()
            .id("outliner-level")
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(24.))
            .pl(px(6.))
            .pr_2()
            .text_sm()
            .border_b_1()
            .border_color(rgb(ui::BORDER))
            .child(crate::icons::icon("scene", color, 14.))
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
                    .flex()
                    .items_center()
                    .gap_1()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(0x5a5a5a))
                    .bg(rgb(0x3a3a3a))
                    .hover(|style| style.bg(rgb(0x4a4a4a)))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(rgb(0xffffff))
                    .child(crate::icons::icon("level-settings", 0xffffff, 12.))
                    .child(tr("Level Settings"))
                    .tooltip(ui::tooltip(tr("Open Level Settings: the level's music and what runs in it")))
                    .on_click(|_, _, cx| super::level_settings::show(cx)),
            )
            .into_any_element(),
    )
}

/// Rilascio di righe trascinate: su una cartella le entità ci entrano e le
/// cartelle ci finiscono dentro; su un'entità le entità diventano sue figlie;
/// nel vuoto tutto torna in cima.
fn drop_on(this: &mut OutlinerPanel, drag: &OutlinerDrag, folder: Option<String>, row: Option<u64>, cx: &mut Context<OutlinerPanel>) {
    let session = Session::global(cx);
    let target_folder = folder.clone();
    let mut failed = None;
    for path in &drag.folders {
        if Some(path) == target_folder.as_ref() {
            continue;
        }
        if folder.is_none() && row.is_some() {
            // Una cartella non va dentro un'entità.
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

    fn row(id: u64, name: &str, parent: Option<u64>) -> EntityRow {
        EntityRow {
            id,
            name: Some(name.into()),
            parent,
            kinds: Vec::new(),
            script: None,
            folder: None,
        }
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
        let rows = flatten(&entities, &folders, &HashSet::new(), "");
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
        // Una cartella chiusa nasconde il contenuto; il filtro apre e tiene le cartelle che servono.
        let closed = flatten(&entities, &folders, &HashSet::from([crate::folders::row_id("Enemies")]), "");
        assert_eq!(closed.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Empty", "Enemies", "Cube"]);
        let found = flatten(&entities, &folders, &HashSet::from([crate::folders::row_id("Enemies")]), "arm");
        assert_eq!(found.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), ["Enemies", "Guards", "Guard", "Arm"]);
    }

    #[test]
    fn builds_a_sorted_tree() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(3, "Ground", None), row(4, "Arm", Some(1))];
        let rows = flatten(&entities, &BTreeSet::new(), &HashSet::new(), "");
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth)).collect();
        assert_eq!(view, [("Cube", 0), ("Antenna", 1), ("Arm", 1), ("Ground", 0)]);
        assert!(rows[0].has_children);
    }

    #[test]
    fn collapsed_nodes_hide_children_and_orphans_become_roots() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(5, "Orphan", Some(99))];
        let rows = flatten(&entities, &BTreeSet::new(), &HashSet::from([1]), "");
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth)).collect();
        assert_eq!(view, [("Cube", 0), ("Orphan", 0)]);
    }

    #[test]
    fn filter_keeps_matches_and_their_ancestors() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(3, "Ground", None)];
        // Anche se il cubo è chiuso, il figlio trovato si vede.
        let rows = flatten(&entities, &BTreeSet::new(), &HashSet::from([1]), "ANT");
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
}
