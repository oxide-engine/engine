//! La barra delle schede del dock, disegnata dall'editor.
//!
//! Tutto il resto del dock (cornici, split, indicatori di drop, pannelli)
//! resta quello di `gpui-component` (`DockSkin`); qui cambia solo la barra:
//! schede a forma di "card" (angolo in alto a sinistra arrotondato, piede
//! svasato in basso a destra) e una X su ogni scheda.
//!
//! Il dock di `gpui-base` non lascia chiudere né trascinare l'ultima scheda di
//! un'area. In una finestra flottante la sua X chiude la finestra; nella
//! finestra principale è spenta.

use super::Workspace;
use crate::panels::{PanelKind, Panels};
use crate::ui;
use gpui::{
    AnyElement, AnyView, App, AppContext as _, Axis, Bounds, Context, Div, PathBuilder, Pixels, Render, Stateful,
    Window, canvas, div, point, prelude::*, px, rgb,
};
use gpui_base::ResizeHandleContext;
use gpui_component::button::ButtonVariants as _;
use gpui_component::menu::DropdownMenu as _;
use gpui_component::dock::{
    DockAreaRenderer, DockContext, DockPlacement, DockSkin, DragPanel, DropIndicator, NodeId, PanelState,
    TabGroupContext, TabGroupRenderer,
};
use gpui::{ScrollHandle, SharedString};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

const TAB_HEIGHT: f32 = 28.;
/// Raggio dell'angolo in alto a sinistra.
const CORNER: f32 = 9.;
/// Larghezza del piede svasato in basso a destra.
const FOOT: f32 = 10.;

const BAR_BG: u32 = 0x151515;
// Stesso colore della barra in cima a ogni pannello: la scheda attiva ci si raccorda.
const TAB_ACTIVE: u32 = ui::HEADER_BG;
const TAB_IDLE: u32 = 0x1e1e1e;
const TAB_HOVER: u32 = 0x2a2a2a;

/// `DockSkin` con la nostra barra delle schede.
pub struct OxideDockSkin {
    inner: Rc<DockSkin>,
    tabs: Rc<OxideTabs>,
}

impl OxideDockSkin {
    pub fn new(inner: Rc<DockSkin>) -> Self {
        let tabs = Rc::new(OxideTabs {
            inner: inner.tab_group_renderer(),
            scroll: Default::default(),
        });
        Self { inner, tabs }
    }
}

impl DockAreaRenderer for OxideDockSkin {
    fn frame(&self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.frame(window, cx)
    }

    fn split_frame(&self, node: NodeId, axis: Axis, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.split_frame(node, axis, window, cx)
    }

    fn center_frame(&self, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.center_frame(window, cx)
    }

    fn render_split_handle(&self, handle: &ResizeHandleContext, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.inner.render_split_handle(handle, window, cx)
    }

    fn closed_dock_extent(&self, placement: DockPlacement) -> Pixels {
        self.inner.closed_dock_extent(placement)
    }

    fn render_dock(&self, dock: &DockContext, content: AnyElement, window: &mut Window, cx: &mut App) -> AnyElement {
        self.inner.render_dock(dock, content, window, cx)
    }

    fn build_placeholder(
        &self,
        state: &PanelState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Arc<dyn gpui_component::dock::BasePanelView>> {
        self.inner.build_placeholder(state, window, cx)
    }

    fn tab_group_renderer(&self) -> Rc<dyn TabGroupRenderer> {
        self.tabs.clone()
    }
}

struct OxideTabs {
    inner: Rc<dyn TabGroupRenderer>,
    /// Lo scorrimento delle schede di ogni gruppo, e l'ultima scheda attiva
    /// portata in vista: con più schede di quante ne stanno, la barra scorre.
    scroll: RefCell<HashMap<u64, (ScrollHandle, Option<usize>)>>,
}

impl TabGroupRenderer for OxideTabs {
    fn frame(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.frame(group, window, cx)
    }

    fn content_frame(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> Stateful<Div> {
        self.inner.content_frame(group, window, cx)
    }

    fn render_active_panel(&self, panel: AnyView, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> AnyElement {
        self.inner.render_active_panel(panel, group, window, cx)
    }

    fn render_drop_indicator(&self, indicator: DropIndicator, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.inner.render_drop_indicator(indicator, window, cx)
    }

    fn render_empty(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> Option<AnyElement> {
        self.inner.render_empty(group, window, cx)
    }

    fn render_tab_bar(&self, group: &TabGroupContext, window: &mut Window, cx: &mut App) -> AnyElement {
        let active = group.active_ix();
        let count = group.panels().len();
        let window_id = window.window_handle().window_id();
        let floating = Workspace::global(cx).read(cx).entry(window_id).is_some_and(|entry| !entry.main);
        let droppable = group.is_droppable();
        let node = group.node();

        // Le schede scorrono in orizzontale (rotellina) quando non ci stanno; la
        // scheda attiva viene portata in vista quando cambia.
        let scroll = {
            let mut handles = self.scroll.borrow_mut();
            let (handle, shown) = handles.entry(node.as_u64()).or_default();
            // Anche quando il gruppo cambia larghezza (finestra, split): la
            // scheda attiva deve restare tutta in vista, non solo quando cambia.
            let view = handle.bounds();
            let clipped = handle
                .bounds_for_item(active)
                .is_some_and(|item| item.left() < view.left() || item.right() > view.right());
            if *shown != Some(active) || clipped {
                *shown = Some(active);
                handle.scroll_to_item(active);
            }
            handle.clone()
        };
        let mut bar = div()
            .id(("tab-bar", node.as_u64()))
            .flex()
            .items_end()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .pl_1()
            .overflow_x_scroll()
            .track_scroll(&scroll);
        let mut titles: Vec<(SharedString, &'static str)> = Vec::new();

        for (ix, panel) in group.panels().iter().enumerate() {
            let id = panel.panel_id(cx);
            // I pannelli dei documenti degli asset non sono fra i pannelli fissi.
            let title = crate::i18n::tr(Panels::kind_of(id, cx).map(PanelKind::title).unwrap_or_else(|| {
                match panel.panel_name(cx) {
                    crate::panels::asset_document::PREVIEW_NAME => "Preview",
                    crate::panels::asset_document::DETAILS_NAME => "Details",
                    crate::panels::anim_document::PREVIEW_NAME => "Preview",
                    crate::panels::anim_document::CLIPS_NAME => "Clips",
                    crate::panels::anim_document::SKELETON_NAME => "Skeleton",
                    crate::panels::anim_document::GRAPH_NAME => "State Machine",
                    crate::material::PANEL_NAME => "Graph",
                    crate::effect::PANEL_NAME => "Effect",
                    crate::strings::PANEL_NAME => "String Table",
                    crate::panels::ui_editor::HIERARCHY_NAME => "Hierarchy",
                    crate::panels::ui_editor::PREVIEW_NAME => "UI Preview",
                    crate::panels::ui_editor::WIDGET_NAME => "Widget",
                    _ => "Panel",
                }
            }));
            let icon_name = Panels::kind_of(id, cx).map(PanelKind::icon).unwrap_or_else(|| match panel.panel_name(cx) {
                crate::panels::asset_document::PREVIEW_NAME => "visualize",
                crate::panels::asset_document::DETAILS_NAME => "details",
                crate::panels::anim_document::PREVIEW_NAME => "visualize",
                crate::panels::anim_document::SKELETON_NAME => "skeleton",
                crate::panels::anim_document::CLIPS_NAME | crate::panels::anim_document::GRAPH_NAME => "animation",
                crate::material::PANEL_NAME => "material",
                crate::effect::PANEL_NAME => "particles",
                crate::strings::PANEL_NAME => "language",
                crate::panels::ui_editor::HIERARCHY_NAME => "outliner",
                crate::panels::ui_editor::PREVIEW_NAME => "ui",
                crate::panels::ui_editor::WIDGET_NAME => "details",
                _ => "document",
            });
            titles.push((title.clone(), icon_name));
            let selected = ix == active;
            let closable = group.is_panel_closable(id, cx);
            // L'ultima scheda di una finestra flottante chiude la finestra.
            let closes_window = !closable && floating && count == 1;
            let close_enabled = closable || closes_window;

            let close = div()
                .id(("tab-close", ix))
                .size(px(16.))
                .ml_2()
                .rounded(px(3.))
                .flex()
                .items_center()
                .justify_center()
                .font_family("Segoe Fluent Icons")
                .text_size(px(8.))
                .text_color(rgb(if close_enabled { ui::TEXT_DIM } else { 0x4a4a4a }))
                .when(close_enabled, |this| {
                    this.hover(|this| this.bg(rgb(0x444444)).text_color(rgb(0xffffff))).on_click({
                        let group = group.clone();
                        move |_, window, cx| {
                            cx.stop_propagation();
                            if closes_window {
                                let workspace = Workspace::global(cx);
                                cx.defer(move |cx| workspace.update(cx, |this, cx| this.close_window(window_id, cx)));
                            } else {
                                group.close(id, window, cx);
                            }
                        }
                    })
                })
                .child("\u{E8BB}");

            let mut tab = div()
                .id(("tab", ix))
                .group("tab")
                .relative()
                .flex_shrink_0()
                .flex()
                .items_center()
                .h(px(TAB_HEIGHT))
                .pl_3()
                .pr(px(FOOT + 4.))
                .text_sm()
                .text_color(rgb(if selected { 0xffffff } else { 0x9a9a9a }))
                .child(tab_shape(selected))
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(crate::icons::icon(icon_name, if selected { 0xe8e8e8 } else { 0x8a8a8a }, 13.))
                        .child(title.clone()),
                )
                .child(close)
                .on_click({
                    let group = group.clone();
                    move |_, window, cx| group.select_tab(ix, window, cx)
                });

            if let Some(drag) = group.drag_panel(ix, cx) {
                tab = tab.on_drag(drag, move |drag: &DragPanel, offset, _, cx| {
                    cx.stop_propagation();
                    drag.set_drag_offset(offset);
                    drag.set_preview_size(gpui::size(px(160.), px(TAB_HEIGHT)));
                    cx.new(|_| TabPreview { title: title.clone() })
                });
            }
            if droppable {
                tab = tab
                    .drag_over::<DragPanel>(|this, _, _, _| this.border_l_2().border_color(rgb(ui::ACCENT)))
                    .on_drop({
                        let group = group.clone();
                        move |drag: &DragPanel, window, cx| group.drop_panel(drag.clone(), Some(ix), true, window, cx)
                    });
            }
            bar = bar.child(tab);
        }

        // Spazio vuoto dopo le schede: ci si lascia cadere una scheda in fondo.
        let mut rest = div().id("tab-bar-rest").flex_1().min_w(px(24.)).h_full();
        if droppable {
            rest = rest
                .drag_over::<DragPanel>(|this, _, _, _| this.bg(ui::with_alpha(ui::ACCENT, 0.2)))
                .on_drop({
                    let group = group.clone();
                    move |drag: &DragPanel, window, cx| {
                        let ix = (drag.source() == node).then(|| count.saturating_sub(1));
                        group.drop_panel(drag.clone(), ix, false, window, cx);
                    }
                });
        }
        let bar = bar.child(rest);
        // "▾": l'elenco di tutte le schede del gruppo, anche quelle fuori vista.
        let list = {
            let group = group.clone();
            gpui_component::button::Button::new(("tab-list", node.as_u64()))
                .label("▾")
                .ghost()
                .compact()
                .dropdown_menu(move |mut menu, _, _| {
                    for (ix, (title, icon)) in titles.iter().enumerate() {
                        let group = group.clone();
                        menu = menu.item(
                            gpui_component::menu::PopupMenuItem::new(title.clone())
                                .when(ix != active, |item| item.icon(crate::icons::component(icon)))
                                .checked(ix == active)
                                .on_click(move |_, window, cx| group.select_tab(ix, window, cx)),
                        );
                    }
                    menu
                })
        };
        div()
            .flex()
            .items_end()
            .flex_shrink_0()
            .h(px(TAB_HEIGHT + 4.))
            .bg(rgb(BAR_BG))
            .child(bar)
            .when(count > 1, |this| this.child(div().flex_shrink_0().h_full().flex().items_center().px_1().child(list)))
            .into_any_element()
    }
}

/// Lo sfondo della scheda: angolo in alto a sinistra arrotondato, angolo in
/// alto a destra appena smussato, piede svasato in basso a destra che si
/// raccorda con il pannello sotto.
fn tab_shape(selected: bool) -> impl IntoElement {
    let layer = |color: u32| {
        canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, _| {
                if let Some(path) = card_path(bounds) {
                    window.paint_path(path, rgb(color));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    };
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(layer(if selected { TAB_ACTIVE } else { TAB_IDLE }))
        // Al passaggio del mouse una scheda non attiva si schiarisce.
        .when(!selected, |this| {
            this.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .opacity(0.)
                    .group_hover("tab", |this| this.opacity(1.))
                    .child(layer(TAB_HOVER)),
            )
        })
}

fn card_path(bounds: Bounds<Pixels>) -> Option<gpui::Path> {
    let x = bounds.origin.x;
    let y = bounds.origin.y;
    let w = bounds.size.width;
    let h = bounds.size.height;
    let body = w - px(FOOT);
    let r = px(CORNER);
    let small = px(2.);
    let mut builder = PathBuilder::fill();
    builder.move_to(point(x, y + h));
    builder.line_to(point(x, y + r));
    builder.curve_to(point(x + r, y), point(x, y));
    builder.line_to(point(x + body - small, y));
    builder.curve_to(point(x + body, y + small), point(x + body, y));
    builder.line_to(point(x + body, y + h - px(FOOT)));
    builder.curve_to(point(x + w, y + h), point(x + body, y + h));
    builder.close();
    builder.build().ok()
}

/// Quello che segue il cursore mentre si trascina una scheda.
struct TabPreview {
    title: gpui::SharedString,
}

impl Render for TabPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .flex()
            .items_center()
            .h(px(TAB_HEIGHT))
            .w(px(160.))
            .pl_3()
            .text_sm()
            .text_color(rgb(0xffffff))
            .opacity(0.9)
            .child(tab_shape(true))
            .child(div().relative().child(self.title.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn card_path_builds() {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(120.), px(TAB_HEIGHT)));
        assert!(card_path(bounds).is_some());
    }
}
