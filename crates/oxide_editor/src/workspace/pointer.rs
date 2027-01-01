//! The mouse, where the game's window takes it from the editor.
//!
//! The viewport is a window of the game inside ours: presses and moves over it go to the game, and
//! the editor sees none. But its menus, drawers and tooltips live of those events, so what they
//! miss is told here: a press in the game is a press outside everything, and a pointer that goes
//! into it has left.

use super::Workspace;
use gpui::{App, InputEvent as _, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Window, point, px};
use std::sync::Mutex;

/// A point where the editor draws nothing.
fn outside() -> Point<Pixels> {
    point(px(-1.), px(-1.))
}

/// The keyboard is no longer of the field or of the panel that has it: the level has it, if the
/// window shows it, so that Delete is not for what was chosen in the Content Browser.
pub fn let_go(window: &mut Window, cx: &mut App) {
    let level = Workspace::global(cx).read(cx).level_focus.get(&window.window_handle().window_id()).cloned();
    match level {
        Some(level) => window.focus(&level, cx),
        None => window.blur(cx),
    }
}

/// The user pressed in the viewport: menus and drawers close, and a field being typed in keeps
/// its value, as with a press on an empty part of the editor.
pub fn pressed_outside(window: &mut Window, cx: &mut App) {
    // A drag of ours ends with a release: not with this one.
    if cx.has_active_drag() {
        return;
    }
    let position = outside();
    let button = MouseButton::Left;
    window.dispatch_event(MouseDownEvent { button, position, click_count: 1, ..Default::default() }.to_platform_input(), cx);
    window.dispatch_event(MouseUpEvent { button, position, click_count: 1, ..Default::default() }.to_platform_input(), cx);
    let_go(window, cx);
}

/// Where `editor.mouse` has put the mouse of the editor.
static TOLD: Mutex<Option<Point<Pixels>>> = Mutex::new(None);

/// A tool moves the mouse of the editor: it is there although the pointer of the computer is not.
pub fn told(at: Point<Pixels>) {
    *TOLD.lock().unwrap() = Some(at);
}

/// To call at every draw of a window: one comes when the pointer enters or leaves it. When it
/// is gone and the last move was still inside, nothing stays lit under it.
pub(super) fn watch_leaving(window: &Window, cx: &mut App) {
    let gone = |window: &Window| {
        let (at, size) = (window.mouse_position(), window.viewport_size());
        let inside = at.x >= px(0.) && at.y >= px(0.) && at.x < size.width && at.y < size.height;
        inside && !window.is_window_hovered() && *TOLD.lock().unwrap() != Some(at)
    };
    // During a drag the window still gets the moves, also from outside.
    if !gone(window) || crate::win32::any_button_down() {
        return;
    }
    window.defer(cx, move |window, cx| {
        if gone(window) && !cx.has_active_drag() {
            let left = MouseMoveEvent { position: outside(), pressed_button: None, modifiers: Modifiers::default() };
            window.dispatch_event(left.to_platform_input(), cx);
        }
    });
}
