//! Where there is no editor to live in (a server on Linux): no window is a child of
//! another one. The same functions as `host_window`, which do nothing.

use bevy::math::{IVec2, Vec2};
use bevy::window::RawHandleWrapper;
use oxide_protocol::ViewportBounds;

pub fn focus(_: isize) {}

pub fn is_focused(_: isize) -> bool {
    false
}

pub fn any_button_down() -> bool {
    false
}

pub fn cursor_on_editor(_: isize) -> bool {
    false
}

pub fn place_in_host(_: isize) -> Option<IVec2> {
    None
}

pub struct CapturedCursor;

impl CapturedCursor {
    pub fn take(_: isize) -> Option<Self> {
        None
    }

    pub fn movement(&mut self) -> Vec2 {
        Vec2::ZERO
    }
}

pub fn cursor_position() -> Option<IVec2> {
    None
}

pub fn focus_editor(_: isize) {}

pub fn in_foreground(_: isize) -> bool {
    false
}

pub fn hwnd_of(_: &RawHandleWrapper) -> Option<isize> {
    None
}

pub fn attach(_: isize, _: isize) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub fn current_parent(_: isize) -> Option<isize> {
    None
}

pub fn ensure_child_style(_: isize) {}

pub fn set_bounds(_: isize, _: ViewportBounds) {}

pub fn place(_: isize, _: ViewportBounds, _: bool) {}

pub fn set_clip(_: isize, _: u32, _: u32, _: Option<u32>, _: &[[i32; 4]]) {}

pub fn is_visible(_: isize) -> bool {
    false
}

pub fn ensure_shown(_: isize) {}
