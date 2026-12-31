//! The dock tab bar, drawn by the editor.
//!
//! All the rest of the dock (frames, splits, drop indicators, panels)
//! stays that of `gpui-component` (`DockSkin`); only the bar changes here:
//! "card"-shaped tabs (rounded top corners, flared foot at the
//! bottom right) and an X on every tab. With many tabs they shrink
//! (title with "…", whole in the tooltip) or, if the user chooses, wrap
//! onto several rows (`Settings::wrap_tabs`).
//!
//! The `gpui-base` dock does not let the last tab of an area be closed. In a
//! floating window its X closes the window; in the main window it is off.
//! It can be dragged: that is how a floating window goes back into another.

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
/// Radius of the top left corner.
const CORNER: f32 = 9.;
/// Width of the flared foot at the bottom right.
const FOOT: f32 = 10.;
/// Space between the rows of tabs when they wrap.
const ROW_GAP: f32 = 3.;
const TAB_PAD_LEFT: f32 = 12.;
const TAB_PAD_RIGHT: f32 = FOOT + 4.;
const ICON_SIZE: f32 = 13.;
const ICON_GAP: f32 = 6.;
const CLOSE_SIZE: f32 = 16.;
const CLOSE_GAP: f32 = 8.;
/// The narrowest tab: icon and X always stay in view, plus a bit of
/// title for the dots.
const TAB_MIN_WIDTH: f32 = TAB_PAD_LEFT + ICON_SIZE + ICON_GAP + 14. + CLOSE_GAP + CLOSE_SIZE + TAB_PAD_RIGHT;

const BAR_BG: u32 = 0x151515;
// Same color as the bar at the top of every panel: the active tab blends into it.
const TAB_ACTIVE: u32 = ui::HEADER_BG;
const TAB_IDLE: u32 = 0x1e1e1e;
const TAB_HOVER: u32 = 0x2a2a2a;

/// `DockSkin` with our tab bar.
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
    /// The scroll of the tabs of each group, and the last active tab
    /// brought into view: with more tabs than fit, the bar scrolls.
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
        let wrap = crate::settings::Settings::global(cx).wrap_tabs;

        // On one row the tabs shrink down to icon and X; if they still do not
        // fit they scroll horizontally (wheel), and the active tab is
        // brought into view when it changes. On several rows they wrap.
        let scroll = {
            let mut handles = self.scroll.borrow_mut();
            let (handle, shown) = handles.entry(node.as_u64()).or_default();
            // Also when the group changes width (window, split): the
            // active tab must stay fully in view, not only when it changes.
            let view = handle.bounds();
            let clipped = handle
                .bounds_for_item(active)
                .is_some_and(|item| item.left() < view.left() || item.right() > view.right());
            if !wrap && (*shown != Some(active) || clipped) {
                *shown = Some(active);
                handle.scroll_to_item(active);
            }
            handle.clone()
        };
        let mut bar = div().id(("tab-bar", node.as_u64())).flex().items_end().flex_1().min_w(px(0.)).pl_1();
        bar = if wrap {
            bar.flex_wrap().gap_y(px(ROW_GAP))
        } else {
            // No scrollbar: a tab bar scrolls to the active tab.
            bar.h_full().overflow_x_scroll().track_scroll(&scroll)
        };
        let mut titles: Vec<(SharedString, &'static str)> = Vec::new();

        for (ix, panel) in group.panels().iter().enumerate() {
            let id = panel.panel_id(cx);
            // The panels of the asset documents are not among the fixed panels.
            let title = crate::i18n::tr(Panels::kind_of(id, cx).map(PanelKind::title).unwrap_or_else(|| {
                match panel.panel_name(cx) {
                    crate::panels::asset_document::PREVIEW_NAME => "Preview",
                    crate::panels::asset_document::DETAILS_NAME => "Details",
                    crate::panels::anim_document::PREVIEW_NAME => "Preview",
                    crate::panels::anim_document::CLIPS_NAME => "Clips",
                    crate::panels::anim_document::SKELETON_NAME => "Skeleton",
                    crate::panels::anim_document::GRAPH_NAME => "State Machine",
                    crate::panels::anim_document::CANVAS_NAME => "Graph",
                    crate::panels::anim_document::INSPECTOR_NAME => "Inspector",
                    crate::material::PANEL_NAME => "Graph",
                    crate::effect::PANEL_NAME => "Effect",
                    crate::actor_window::PANEL_NAME => oxide_protocol::actors::LABEL,
                    crate::strings::PANEL_NAME => "String Table",
                    crate::waveform::PANEL_NAME => "Waveform",
                    crate::panels::ui_editor::HIERARCHY_NAME => "Hierarchy",
                    crate::panels::ui_editor::PREVIEW_NAME => "UI Preview",
                    crate::panels::ui_editor::WIDGET_NAME => "Widget",
                    crate::tarsia_editor::PANEL_NAME => "Script",
                    crate::query_editor::PANEL_NAME => "AI Query",
                    crate::procedural_editor::PANEL_NAME => "Procedural Graph",
                    name => crate::addons::document::panel_look(name).map_or("Panel", |(title, _)| title),
                }
            }));
            let icon_name = Panels::kind_of(id, cx).map(PanelKind::icon).unwrap_or_else(|| match panel.panel_name(cx) {
                crate::panels::asset_document::PREVIEW_NAME => "visualize",
                crate::panels::asset_document::DETAILS_NAME => "details",
                crate::panels::anim_document::PREVIEW_NAME => "visualize",
                crate::panels::anim_document::SKELETON_NAME => "skeleton",
                crate::panels::anim_document::CLIPS_NAME => "animation",
                crate::panels::anim_document::GRAPH_NAME => "state-machine",
                crate::panels::anim_document::CANVAS_NAME => "pose-graph",
                crate::panels::anim_document::INSPECTOR_NAME => "details",
                crate::material::PANEL_NAME => "material",
                crate::effect::PANEL_NAME => "particles",
                crate::actor_window::PANEL_NAME => "actor",
                crate::strings::PANEL_NAME => "language",
                crate::waveform::PANEL_NAME => "waveform",
                crate::panels::ui_editor::HIERARCHY_NAME => "outliner",
                crate::panels::ui_editor::PREVIEW_NAME => "ui",
                crate::panels::ui_editor::WIDGET_NAME => "details",
                crate::tarsia_editor::PANEL_NAME => "script",
                crate::query_editor::PANEL_NAME => "ai-query",
                crate::procedural_editor::PANEL_NAME => "procedural-graph",
                name => crate::addons::document::panel_look(name).map_or("document", |(_, icon)| icon),
            });
            titles.push((title.clone(), icon_name));
            let selected = ix == active;
            let closable = group.is_panel_closable(id, cx);
            // The last tab of a floating window closes the window.
            let closes_window = !closable && floating && count == 1;
            let close_enabled = closable || closes_window;

            let close = div()
                .id(("tab-close", ix))
                .flex_none()
                .size(px(CLOSE_SIZE))
                .ml(px(CLOSE_GAP))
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

            // The tab shrinks (with the others, proportionally) until
            // only icon and X are left; the title is shortened with "…" and whole
            // it can be read in the tooltip.
            let mut tab = div()
                .id(("tab", ix))
                .group("tab")
                .relative()
                .flex_shrink(1.)
                .min_w(px(TAB_MIN_WIDTH))
                .flex()
                .items_center()
                .h(px(TAB_HEIGHT))
                .pl(px(TAB_PAD_LEFT))
                .pr(px(TAB_PAD_RIGHT))
                .text_sm()
                .text_color(rgb(if selected { 0xffffff } else { 0x9a9a9a }))
                .tooltip(ui::tooltip(title.clone()))
                .child(tab_shape(selected))
                .child(
                    div()
                        .relative()
                        .flex()
                        .flex_shrink(1.)
                        .min_w(px(0.))
                        .items_center()
                        .gap(px(ICON_GAP))
                        .child(crate::icons::icon(icon_name, if selected { 0xe8e8e8 } else { 0x8a8a8a }, ICON_SIZE))
                        .child(
                            div()
                                .flex_shrink(1.)
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(title.clone()),
                        ),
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

        // Empty space after the tabs: a tab can be dropped there at the end.
        let mut rest = div().id("tab-bar-rest").flex_1().min_w(px(24.)).when(wrap, |this| this.h(px(TAB_HEIGHT))).when(!wrap, |this| this.h_full());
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
        // "▾": the list of all the tabs of the group, also those out of view.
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
                    menu.separator().item(
                        gpui_component::menu::PopupMenuItem::new(crate::i18n::tr("Tabs on Multiple Rows"))
                            .checked(wrap)
                            .on_click(move |_, _, cx| toggle_wrap(cx)),
                    )
                })
        };
        // Next to "▾": the switch between narrow tabs on one row and
        // whole tabs on several rows (applies to all the panes).
        let wrap_toggle = div()
            .id(("tab-wrap", node.as_u64()))
            .flex_none()
            .size(px(20.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(3.))
            .cursor_pointer()
            .when(wrap, |this| this.bg(rgb(0x1d3d5e)))
            .hover(|this| this.bg(rgb(0x3a3a3a)))
            .tooltip(ui::tooltip(crate::i18n::tr(if wrap { "Fit Tabs on One Row" } else { "Show Tabs on Multiple Rows" })))
            .child(crate::icons::icon("tabs-wrap", if wrap { 0xffffff } else { 0x8a8a8a }, 13.))
            .on_click(|_, _, cx| {
                cx.stop_propagation();
                toggle_wrap(cx);
            });
        let controls = div()
            .flex_none()
            .h(px(TAB_HEIGHT + 4.))
            .flex()
            .items_center()
            .gap_px()
            .px_1()
            .child(wrap_toggle)
            .child(list);
        div()
            .flex()
            .flex_shrink_0()
            .bg(rgb(BAR_BG))
            .when(wrap, |this| this.items_start().pt(px(4.)))
            .when(!wrap, |this| this.items_end().h(px(TAB_HEIGHT + 4.)))
            .child(bar)
            .when(count > 1, |this| this.child(controls.when(wrap, |this| this.mt(px(-4.)))))
            .into_any_element()
    }
}

/// Tabs on several rows or narrow on one row: an editor preference.
fn toggle_wrap(cx: &mut App) {
    crate::settings::update(cx, |settings| settings.wrap_tabs ^= true);
}

/// The tab background: top left corner rounded, top
/// right corner just softened, flared foot at the bottom right that blends
/// into the panel below.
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
        // On mouse hover an inactive tab brightens.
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
    // The same radius on the two top corners, but never more than fits:
    // half the body width and the height above the foot.
    let r = px(corner_radius(f32::from(body), f32::from(h)));
    let mut builder = PathBuilder::fill();
    builder.move_to(point(x, y + h));
    builder.line_to(point(x, y + r));
    builder.curve_to(point(x + r, y), point(x, y));
    builder.line_to(point(x + body - r, y));
    builder.curve_to(point(x + body, y + r), point(x + body, y));
    builder.line_to(point(x + body, y + h - px(FOOT)));
    builder.curve_to(point(x + w, y + h), point(x + body, y + h));
    builder.close();
    builder.build().ok()
}

fn corner_radius(body: f32, height: f32) -> f32 {
    CORNER.min(body / 2.).min(height - FOOT).max(0.)
}

/// What follows the cursor while a tab is dragged.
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

    #[test]
    fn top_corners_are_rounded_even_when_narrow() {
        // A tab of normal size: both corners with the full radius.
        assert_eq!(corner_radius(120., TAB_HEIGHT), CORNER);
        // A very narrow tab: the radius shrinks but does not go negative.
        assert_eq!(corner_radius(10., TAB_HEIGHT), 5.);
        assert_eq!(corner_radius(-4., TAB_HEIGHT), 0.);
        let narrow = Bounds::new(point(px(0.), px(0.)), size(px(TAB_MIN_WIDTH), px(TAB_HEIGHT)));
        assert!(card_path(narrow).is_some());
    }

    #[test]
    fn narrowest_tab_keeps_icon_and_close() {
        assert!(TAB_MIN_WIDTH >= TAB_PAD_LEFT + ICON_SIZE + CLOSE_GAP + CLOSE_SIZE + TAB_PAD_RIGHT);
    }
}
