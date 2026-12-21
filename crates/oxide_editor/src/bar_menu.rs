//! The dropdown menus of a toolbar that behave as a menu bar: once one is
//! open, moving the pointer over another trigger of the same bar opens that one,
//! without a click (as Unreal's viewport toolbar).
//!
//! `Button::bar_menu(builder)` takes the place of gpui-component's
//! `dropdown_menu(builder)`: the same `PopupMenu` builder, but the open menu is
//! kept in [`BarMenus`] instead of inside each popover.

use std::rc::Rc;

use gpui::{
    Anchor, App, Context, DismissEvent, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Window, div,
};
use gpui_component::button::Button;
use gpui_component::menu::PopupMenu;
use gpui_component::popover::Popover;

/// Wider than gpui-component's default: the entries of the bar read at a glance.
const MENU_MIN_WIDTH: f32 = 220.;

type Builder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// The menu of a bar that is open, and a counter that changes at every
/// opening (a menu is built again each time it opens, so its checks are current).
#[derive(Default)]
pub struct BarMenus {
    open: Option<SharedString>,
    opening: u64,
}

impl gpui::Global for BarMenus {}

impl BarMenus {
    /// The id of the open menu, if any.
    pub fn open(cx: &App) -> Option<SharedString> {
        cx.try_global::<Self>().and_then(|menus| menus.open.clone())
    }

    fn opening(cx: &App) -> u64 {
        cx.try_global::<Self>().map_or(0, |menus| menus.opening)
    }

    fn set(open: Option<SharedString>, cx: &mut App) {
        let menus = cx.default_global::<Self>();
        if open.is_some() && open != menus.open {
            menus.opening += 1;
        }
        menus.open = open;
    }

    /// Closes `id` if it is the open one (a newer menu stays open).
    fn close(id: &SharedString, cx: &mut App) {
        if Self::open(cx).as_ref() == Some(id) {
            Self::set(None, cx);
        }
    }
}

pub trait BarMenu {
    /// A dropdown menu that opens at once when the pointer comes over its
    /// button while another menu of the bar is open.
    fn bar_menu(self, builder: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static) -> BarMenuPopover;
}

impl BarMenu for Button {
    fn bar_menu(mut self, builder: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static) -> BarMenuPopover {
        let id = SharedString::from(format!("bar-menu:{:?}", self.interactivity().element_id));
        BarMenuPopover { id, trigger: self, builder: Rc::new(builder) }
    }
}

#[derive(IntoElement)]
pub struct BarMenuPopover {
    id: SharedString,
    trigger: Button,
    builder: Builder,
}

/// The menu built for an opening, kept while it stays open.
#[derive(Default)]
struct MenuState {
    menu: Option<(u64, Entity<PopupMenu>)>,
}

impl RenderOnce for BarMenuPopover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let id = self.id;
        let open = BarMenus::open(cx).as_ref() == Some(&id);
        let state = window.use_keyed_state(id.clone(), cx, |_, _| MenuState::default());
        let builder = self.builder;
        let hover_id = id.clone();
        let change_id = id.clone();
        let content_id = id.clone();
        div()
            .id(SharedString::from(format!("{id}:hover")))
            .on_hover(move |hovered, window, cx| {
                if *hovered && BarMenus::open(cx).is_some_and(|open| open != hover_id) {
                    BarMenus::set(Some(hover_id.clone()), cx);
                    window.refresh();
                }
            })
            .child(
                Popover::new(SharedString::from(format!("{id}:popover")))
                    .appearance(false)
                    .overlay_closable(false)
                    .trigger(self.trigger)
                    .anchor(Anchor::TopLeft)
                    .open(open)
                    .on_open_change(move |open, window, cx| {
                        if *open {
                            BarMenus::set(Some(change_id.clone()), cx);
                        } else {
                            BarMenus::close(&change_id, cx);
                        }
                        window.refresh();
                    })
                    .content(move |_, window, cx| {
                        let opening = BarMenus::opening(cx);
                        if let Some((built, menu)) = state.read(cx).menu.clone()
                            && built == opening
                        {
                            return menu;
                        }
                        let builder = builder.clone();
                        let menu = PopupMenu::build(window, cx, move |menu, window, cx| builder(menu.min_w(gpui::px(MENU_MIN_WIDTH)), window, cx));
                        menu.focus_handle(cx).focus(window, cx);
                        let id = content_id.clone();
                        // A click outside or on an entry closes it. Weak handle: the
                        // listener lives as long as the menu, which the state owns.
                        let state_handle = state.downgrade();
                        window
                            .subscribe(&menu, cx, move |_, _: &DismissEvent, window, cx| {
                                BarMenus::close(&id, cx);
                                let _ = state_handle.update(cx, |state, _| state.menu = None);
                                window.refresh();
                            })
                            .detach();
                        state.update(cx, |state, _| state.menu = Some((opening, menu.clone())));
                        menu
                    }),
            )
    }
}
