//! A menu at the place of a right click: gpui-component's `PopupMenu`, with its
//! submenus and its keys. The panel that opened it keeps it and draws it, also
//! over the viewport.

use gpui::{
    AnyElement, Context, DismissEvent, Entity, FocusHandle, Focusable as _, IntoElement as _, ParentElement as _, Pixels, Point, SharedString,
    Subscription, Window, anchored, deferred, div, prelude::*, px,
};
use gpui_component::menu::{PopupMenu, PopupMenuItem};

pub struct ContextMenu {
    position: Point<Pixels>,
    menu: Entity<PopupMenu>,
    _dismissed: Subscription,
}

impl ContextMenu {
    /// Opens a menu at `position`. `slot` is where the panel keeps it: it is
    /// emptied when the menu closes, and the keyboard goes back where it was.
    pub fn open<V: 'static>(
        position: Point<Pixels>,
        slot: fn(&mut V) -> &mut Option<Self>,
        window: &mut Window,
        cx: &mut Context<V>,
        build: impl FnOnce(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu,
    ) -> Self {
        let before: Option<FocusHandle> = window.focused(cx);
        let menu = PopupMenu::build(window, cx, move |menu, window, cx| build(menu.min_w(px(200.)), window, cx));
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe_in(&menu, window, move |panel, menu, _: &DismissEvent, window, cx| {
            if slot(panel).as_ref().is_some_and(|open| open.menu == *menu) {
                *slot(panel) = None;
                if let Some(before) = &before {
                    before.focus(window, cx);
                }
                cx.notify();
            }
        });
        Self { position, menu, _dismissed: dismissed }
    }

    pub fn render(&self) -> AnyElement {
        deferred(anchored().position(self.position).snap_to_window_with_margin(px(8.)).child(self.menu.clone())).with_priority(1).into_any_element()
    }
}

/// An entry with its icon and, if it needs one, a tooltip.
pub fn item(icon: &str, label: impl Into<SharedString>, tip: Option<SharedString>) -> PopupMenuItem {
    let label = label.into();
    let entry = match tip {
        None => PopupMenuItem::new(label),
        Some(tip) => {
            let shown = label.clone();
            PopupMenuItem::element(move |_, _| div().id(shown.clone()).child(shown.clone()).tooltip(crate::ui::tooltip(tip.clone()))).accessibility_label(label)
        }
    };
    entry.icon(crate::icons::component(icon))
}
