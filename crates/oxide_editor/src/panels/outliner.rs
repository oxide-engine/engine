//! Outliner: la gerarchia delle entità (genitori e figli di Bevy, da `ChildOf`).

use crate::i18n::{tr, trf};
use super::{PanelKind, bounds_tracker, panel_presentation};
use crate::brp::{EntityRow, entity_label};
use crate::session::Session;
use crate::ui;
use gpui::{Context, FocusHandle, Window, div, prelude::*, px, rgb};
use gpui_component::dock::BasePanel;
use std::collections::{HashMap, HashSet};

pub struct OutlinerPanel {
    focus: FocusHandle,
    collapsed: HashSet<u64>,
}

/// Una riga dell'albero, già nell'ordine di visualizzazione.
#[derive(Debug, Clone, PartialEq)]
pub struct TreeRow {
    pub id: u64,
    pub label: String,
    pub depth: usize,
    pub has_children: bool,
}

/// Appiattisce la gerarchia in righe, saltando i figli dei nodi chiusi.
/// I fratelli sono in ordine di nome; un genitore che non è nella lista
/// (per esempio un'entità dell'editor) rende il figlio una radice.
pub fn flatten(entities: &[EntityRow], collapsed: &HashSet<u64>) -> Vec<TreeRow> {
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

    let mut out = Vec::new();
    let mut stack: Vec<(&EntityRow, usize)> = children
        .get(&None)
        .map(|roots| roots.iter().rev().map(|row| (*row, 0)).collect())
        .unwrap_or_default();
    while let Some((row, depth)) = stack.pop() {
        let kids = children.get(&Some(row.id));
        out.push(TreeRow {
            id: row.id,
            label: label(row),
            depth,
            has_children: kids.is_some_and(|kids| !kids.is_empty()),
        });
        if let Some(kids) = kids
            && !collapsed.contains(&row.id)
        {
            stack.extend(kids.iter().rev().map(|kid| (*kid, depth + 1)));
        }
    }
    out
}

impl OutlinerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = Session::global(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            focus: cx.focus_handle(),
            collapsed: HashSet::new(),
        }
    }
}

panel_presentation!(OutlinerPanel, PanelKind::Outliner);

impl BasePanel for OutlinerPanel {
    fn panel_name(&self) -> &'static str {
        PanelKind::Outliner.name()
    }
}

impl Render for OutlinerPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = Session::global(cx);
        let (rows, selected, count) = {
            let state = session.read(cx);
            (flatten(&state.entities, &self.collapsed), state.selected, state.entities.len())
        };

        let items = rows.into_iter().map(|row| {
            let id = row.id;
            let is_selected = selected == Some(id);
            let collapsed = self.collapsed.contains(&id);
            let session = session.clone();
            div()
                .id(("outliner-row", id))
                .flex()
                .items_center()
                .min_h(px(22.))
                .py(px(2.))
                .pl(px(6. + row.depth as f32 * 14.))
                .pr_2()
                .text_sm()
                .cursor_pointer()
                .when(is_selected, |style| style.bg(rgb(ui::SELECTED)).text_color(rgb(0xffffff)))
                .when(!is_selected, |style| style.hover(|style| style.bg(rgb(ui::ROW_HOVER))))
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
                .child(div().w(px(10.)).h(px(10.)).mr_2().rounded(px(2.)).bg(rgb(if row.has_children { 0x8a7a4a } else { 0x5a7a9a })))
                .child(row.label)
                .on_click(move |_, _, cx| {
                    session.update(cx, |session, cx| session.select(Some(id), cx));
                })
        });
        let items: Vec<_> = items.collect();

        div()
            .track_focus(&self.focus)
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
                    .px_2()
                    .py_1()
                    .bg(rgb(ui::HEADER_BG))
                    .border_b_1()
                    .border_color(rgb(ui::BORDER))
                    .text_xs()
                    .text_color(rgb(ui::TEXT_DIM))
                    .child(tr("Item Label"))
                    .child(div().flex_1())
                    .child(trf("{count} entities", &[("count", &count)])),
            )
            .child(
                div()
                    .id("outliner-rows")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .py_1()
                    .children(items)
                    // Click nel vuoto: niente selezione.
                    .child(div().id("outliner-empty").h(px(40.)).on_click({
                        let session = session.clone();
                        move |_, _, cx| session.update(cx, |session, cx| session.select(None, cx))
                    })),
            )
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
        }
    }

    #[test]
    fn builds_a_sorted_tree() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(3, "Ground", None), row(4, "Arm", Some(1))];
        let rows = flatten(&entities, &HashSet::new());
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth)).collect();
        assert_eq!(view, [("Cube", 0), ("Antenna", 1), ("Arm", 1), ("Ground", 0)]);
        assert!(rows[0].has_children);
    }

    #[test]
    fn collapsed_nodes_hide_children_and_orphans_become_roots() {
        let entities = vec![row(1, "Cube", None), row(2, "Antenna", Some(1)), row(5, "Orfano", Some(99))];
        let rows = flatten(&entities, &HashSet::from([1]));
        let view: Vec<_> = rows.iter().map(|r| (r.label.as_str(), r.depth)).collect();
        assert_eq!(view, [("Cube", 0), ("Orfano", 0)]);
    }
}
