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
use std::collections::{HashMap, HashSet};

/// Righe trascinate nell'Outliner.
#[derive(Clone)]
pub struct OutlinerDrag {
    entities: Vec<u64>,
    label: SharedString,
}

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
    menu: Option<(Point<Pixels>, Option<u64>)>,
    scroll: ScrollHandle,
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
}

/// Appiattisce la gerarchia in righe, saltando i figli dei nodi chiusi.
/// I fratelli sono in ordine di nome; un genitore che non è nella lista
/// (per esempio un'entità dell'editor) rende il figlio una radice. Con un
/// filtro restano le entità il cui nome lo contiene e i loro antenati, tutti
/// aperti.
pub fn flatten(entities: &[EntityRow], collapsed: &HashSet<u64>, filter: &str) -> Vec<TreeRow> {
    let ids: HashSet<u64> = entities.iter().map(|row| row.id).collect();
    let mut children: HashMap<Option<u64>, Vec<&EntityRow>> = HashMap::new();
    for row in entities {
        let parent = row.parent.filter(|parent| ids.contains(parent));
        children.entry(parent).or_default().push(row);
    }
    let label = |row: &EntityRow| row.name.clone().unwrap_or_else(|| entity_label(row.id));
    for siblings in children.values_mut() {
        siblings.sort_by(|a, b| label(a).to_lowercase().cmp(&label(b).to_lowercase()).then(a.id.cmp(&b.id)));
    }

    let filter = filter.trim().to_lowercase();
    let visible: Option<HashSet<u64>> = (!filter.is_empty()).then(|| {
        let parents: HashMap<u64, Option<u64>> = entities.iter().map(|row| (row.id, row.parent)).collect();
        let mut visible = HashSet::new();
        for row in entities.iter().filter(|row| label(row).to_lowercase().contains(&filter)) {
            let mut current = Some(row.id);
            while let Some(id) = current {
                if !visible.insert(id) {
                    break;
                }
                current = parents.get(&id).copied().flatten().filter(|parent| ids.contains(parent));
            }
        }
        visible
    });

    fn shown<'a>(rows: Option<&Vec<&'a EntityRow>>, visible: &Option<HashSet<u64>>) -> Vec<&'a EntityRow> {
        rows.map(|rows| {
            rows.iter()
                .copied()
                .filter(|row| visible.as_ref().is_none_or(|visible| visible.contains(&row.id)))
                .collect()
        })
        .unwrap_or_default()
    }
    // (riga, profondità, ultima fra i fratelli, linee guida)
    let mut out = Vec::new();
    let roots = shown(children.get(&None), &visible);
    let count = roots.len();
    let mut stack: Vec<(&EntityRow, usize, bool, Vec<bool>)> =
        roots.into_iter().enumerate().rev().map(|(index, row)| (row, 0, index + 1 == count, Vec::new())).collect();
    while let Some((row, depth, is_last, guides)) = stack.pop() {
        let kids = children.get(&Some(row.id));
        let has_children = kids.is_some_and(|kids| !kids.is_empty());
        out.push(TreeRow {
            id: row.id,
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
        });
        if visible.is_some() || !collapsed.contains(&row.id) {
            let kids = shown(kids, &visible);
            let count = kids.len();
            // Sotto la radice non ci sono linee verticali da continuare.
            let mut kid_guides = guides;
            if depth >= 1 {
                kid_guides.push(!is_last);
            }
            stack.extend(
                kids.into_iter().enumerate().rev().map(|(index, kid)| (kid, depth + 1, index + 1 == count, kid_guides.clone())),
            );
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
            scroll: ScrollHandle::new(),
        }
    }

    /// F2: rinomina l'entità principale della selezione.
    pub fn start_rename_selected(cx: &mut App) {
        let Some(selected) = Session::global(cx).read(cx).selected else { return };
        let outliner = cx.global::<Panels>().outliner.clone();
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

    fn begin_rename(&mut self, entity: u64, window: &mut Window, cx: &mut Context<Self>) {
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

    fn open_menu(&mut self, position: Point<Pixels>, row: Option<u64>, cx: &mut Context<Self>) {
        if let Some(row) = row {
            let session = Session::global(cx);
            if !session.read(cx).selection.contains(&row) {
                session.update(cx, |session, cx| session.select(Some(row), cx));
            }
        }
        self.menu = Some((position, row));
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    fn render_menu(&mut self, position: Point<Pixels>, row: Option<u64>, cx: &mut Context<Self>) -> AnyElement {
        let has_selection = row.is_some() || !Session::global(cx).read(cx).selection.is_empty();
        // Le entità si aggiungono dal menu Add: qui solo ciò che riguarda
        // l'entità cliccata (riferimenti, asset) e le modifiche.
        let mut entries: Vec<(SharedString, Option<&'static str>, bool)> = Vec::new();
        entries.push((tr("Rename"), Some("edit.rename"), row.is_some()));
        entries.push((tr("Duplicate"), Some("edit.duplicate"), has_selection));
        entries.push((tr("Copy"), Some("edit.copy"), has_selection));
        entries.push((tr("Paste"), Some("edit.paste"), Session::global(cx).read(cx).clipboard.is_some()));
        entries.push((tr("Delete"), Some("edit.delete"), has_selection));

        let mut separator = false;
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
        if let Some(entity) = row {
            let name = Session::global(cx)
                .read(cx)
                .entities
                .iter()
                .find(|other| other.id == entity)
                .and_then(|other| other.name.clone())
                .unwrap_or_else(|| entity_label(entity));
            list = list.child(
                div()
                    .id("outliner-menu-references")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(4.))
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(ui::SELECTED)))
                    .child(crate::icons::icon("references", 0xb8b8b8, 14.))
                    .child(tr("Show References"))
                    .tooltip(ui::tooltip(tr("See which assets this entity uses, and who else uses them.")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_menu(cx);
                        super::reference_viewer::show_entity_references(entity, name.clone(), cx);
                    })),
            );
        }
        for (index, path) in (if row.is_some() { crate::asset_actions::assets_of_selected(cx) } else { Vec::new() }).into_iter().take(MENU_ASSETS).enumerate() {
            let name = crate::asset_picker::display_name(&path);
            list = list.child(
                div()
                    .id(("outliner-menu-asset", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py(px(4.))
                    .cursor_pointer()
                    .hover(|this| this.bg(rgb(ui::SELECTED)))
                    .child(crate::icons::icon("browse", 0xb8b8b8, 14.))
                    .child(trf("Show {name} in Content Browser", &[("name", &name)]))
                    .tooltip(crate::asset_picker::tooltip(path.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_menu(cx);
                        crate::asset_actions::show_in_content_browser(&path, cx);
                    })),
            );
            separator = true;
        }
        if separator || row.is_some() {
            list = list.child(div().my_1().h(px(1.)).bg(rgb(0x3a3a3a)));
        }
        for (index, (label, id, enabled)) in entries.into_iter().enumerate() {
            let Some(id) = id else {
                list = list.child(div().my_1().h(px(1.)).bg(rgb(0x3a3a3a)));
                continue;
            };
            list = list.child(
                div()
                    .id(("outliner-menu-item", index))
                    .px_3()
                    .py(px(4.))
                    .when(enabled, |this| this.cursor_pointer().hover(|this| this.bg(rgb(ui::SELECTED))))
                    .when(!enabled, |this| this.text_color(rgb(0x666666)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !enabled {
                            return;
                        }
                        this.close_menu(cx);
                        actions::run(id, cx);
                    })),
            );
        }
        deferred(anchored().position(position).child(list)).into_any_element()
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

        let session = Session::global(cx);
        let filter = self.filter(cx);
        let (rows, selection, count) = {
            let state = session.read(cx);
            (flatten(&state.entities, &self.collapsed, &filter), state.selection.clone(), state.entities.len())
        };
        let order: Vec<u64> = rows.iter().map(|row| row.id).collect();
        let renaming = self.renaming.as_ref().map(|(id, input, _)| (*id, input.clone()));

        let items: Vec<AnyElement> = rows
            .into_iter()
            .map(|row| {
                let id = row.id;
                let is_selected = selection.contains(&id);
                let is_primary = selection.last() == Some(&id);
                let collapsed = self.collapsed.contains(&id);
                let order = order.clone();
                let drag_entities = if is_selected { selection.clone() } else { vec![id] };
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
                    .child({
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
                    })
                    .child(label)
                    // Badge degli altri tipi dell'entità (un cubo con un suono).
                    .children(row.extras.iter().map(|extra| {
                        div().ml_1().flex().items_center().opacity(0.8).child(crate::icons::icon(extra.svg_name(), extra.color(), 11.))
                    }))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        window.focus(&this.focus, cx);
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
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.open_menu(event.position, Some(id), cx);
                        }),
                    )
                    .on_drag(
                        OutlinerDrag {
                            entities: drag_entities,
                            label: drag_label,
                        },
                        |drag: &OutlinerDrag, _, _, cx| cx.new(|_| DragPreview(drag.label.clone())),
                    )
                    .drag_over::<OutlinerDrag>(|style, _, _, _| style.bg(rgb(0x2f5f3f)))
                    .on_drop(cx.listener(move |_, drag: &OutlinerDrag, _, cx| {
                        let entities: Vec<u64> = drag.entities.iter().copied().filter(|entity| *entity != id).collect();
                        Session::global(cx).update(cx, |session, cx| session.reparent(entities, Some(id), cx));
                    }))
                    .into_any_element()
            })
            .collect();

        let search = self.search.as_ref().map(|(input, _)| input.clone()).expect("creata sopra");
        let menu = self.menu.map(|(position, row)| self.render_menu(position, row, cx));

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
                    .children(items)
                    // Click nel vuoto: niente selezione; rilascio nel vuoto:
                    // le righe trascinate diventano radici.
                    .child(
                        div()
                            .id("outliner-empty")
                            .min_h(px(60.))
                            .on_click({
                                let session = session.clone();
                                move |_, _, cx| session.update(cx, |session, cx| session.set_selection(Vec::new(), cx))
                            })
                            .drag_over::<OutlinerDrag>(|style, _, _, _| style.bg(rgb(0x2f5f3f)))
                            .on_drop(|drag: &OutlinerDrag, _, cx| {
                                let entities = drag.entities.clone();
                                Session::global(cx).update(cx, |session, cx| session.reparent(entities, None, cx));
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| this.open_menu(event.position, None, cx)),
                    )),
            )
            .children(menu)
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
        }
    }

    #[test]
    fn builds_a_sorted_tree() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(3, "Ground", None), row(4, "Arm", Some(1))];
        let rows = flatten(&entities, &HashSet::new(), "");
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth)).collect();
        assert_eq!(view, [("Cube", 0), ("Antenna", 1), ("Arm", 1), ("Ground", 0)]);
        assert!(rows[0].has_children);
    }

    #[test]
    fn collapsed_nodes_hide_children_and_orphans_become_roots() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(5, "Orfano", Some(99))];
        let rows = flatten(&entities, &HashSet::from([1]), "");
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth)).collect();
        assert_eq!(view, [("Cube", 0), ("Orfano", 0)]);
    }

    #[test]
    fn filter_keeps_matches_and_their_ancestors() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(3, "Ground", None)];
        // Anche se il cubo è chiuso, il figlio trovato si vede.
        let rows = flatten(&entities, &HashSet::from([1]), "ANT");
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
