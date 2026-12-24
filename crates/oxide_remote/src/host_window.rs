//! Win32: the game window as a child of an editor window.

use bevy::math::{IVec2, Vec2};
use bevy::window::RawHandleWrapper;
use oxide_protocol::ViewportBounds;
use raw_window_handle::RawWindowHandle;
use std::ffi::c_void;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, HGDIOBJ, RGN_DIFF, SetWindowRgn};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetParent, GetWindowLongPtrW, IsWindow, IsWindowVisible, SW_SHOWNA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetParent, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WS_CAPTION, WS_CHILD, WS_CLIPSIBLINGS, WS_POPUP, WS_THICKFRAME,
};

/// Gives the keyboard to `child`. The game window is a child of a window of
/// another process, with an input queue of its own: `SetFocus` would move the focus
/// inside the game's queue, while keys go to the one in the foreground.
pub fn focus(child: isize) {
    // Never in front of another application.
    if in_foreground(child) && !is_focused(child) {
        give_keyboard(hwnd(child));
    }
}

/// The keyboard belongs to `child` now.
pub fn is_focused(child: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GUITHREADINFO, GetGUIThreadInfo};
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: `info` is a valid structure to fill in; 0 is the foreground thread.
    unsafe { GetGUIThreadInfo(0, &mut info) }.is_ok() && info.hwndFocus == hwnd(child)
}

/// Brings the keyboard to the editor window or to the game window, with
/// the editor already in the foreground. Attaching the input queues of the two processes
/// would be enough, but a blocked game would also block the editor.
fn give_keyboard(to: HWND) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
    use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
    // Only the process that received the last input can change the foreground
    // window: an empty one (moves nothing and presses nothing) is enough.
    let nothing = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
    // SAFETY: valid structures; on a closed window the call fails.
    unsafe {
        SendInput(&[nothing], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(to);
    }
}

/// A mouse button is pressed now, even outside our window.
pub fn any_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    // SAFETY: read only.
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|button| unsafe { GetAsyncKeyState(i32::from(button.0)) } as u16 & 0x8000 != 0)
}

/// The cursor is on the editor that hosts `child`, but not on `child` (the clipped
/// parts, where menus show, belong to the editor).
pub fn cursor_on_editor(child: isize) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};
    let Some(at) = cursor_position() else { return false };
    // SAFETY: reads only.
    unsafe {
        let under = WindowFromPoint(POINT { x: at.x, y: at.y });
        under != hwnd(child) && GetAncestor(under, GA_ROOT) == GetAncestor(hwnd(child), GA_ROOT)
    }
}

/// Where the top left corner of `child` is in the window that hosts it, in
/// physical pixels: the ones of a picture of that window.
pub fn place_in_host(child: isize) -> Option<IVec2> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetWindowRect};
    let (mut inner, mut outer) = (RECT::default(), RECT::default());
    // SAFETY: reads only, into valid structures.
    unsafe {
        GetWindowRect(hwnd(child), &mut inner).ok()?;
        GetWindowRect(GetAncestor(hwnd(child), GA_ROOT), &mut outer).ok()?;
    }
    Some(IVec2::new(inner.left - outer.left, inner.top - outer.top))
}

/// The mouse grabbed to look around: hidden cursor and unbounded movement. The
/// real cursor stays near the centre of the window and goes back there
/// when it moves away. Destroying it puts the cursor back as it was and where it was:
/// this holds for every way the flight can end. It is created and destroyed on the
/// window thread.
pub struct CapturedCursor {
    home: IVec2,
    center: IVec2,
    last: IVec2,
    /// Past this distance from the centre the cursor goes back there.
    reach: i32,
}

impl CapturedCursor {
    pub fn take(child: isize) -> Option<Self> {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, ShowCursor};
        let home = cursor_position()?;
        let mut rect = RECT::default();
        // SAFETY: `rect` is a valid structure to fill in.
        unsafe { GetWindowRect(hwnd(child), &mut rect) }.ok()?;
        let mut cursor = Self {
            home,
            center: IVec2::new((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2),
            last: home,
            reach: ((rect.right - rect.left).min(rect.bottom - rect.top) / 4).max(8),
        };
        // SAFETY: the `ShowCursor` counter is rebalanced in `drop`; if the
        // process dies Windows removes our contribution by itself.
        unsafe { ShowCursor(false) };
        cursor.recenter();
        Some(cursor)
    }

    /// How far the mouse moved since the last time.
    pub fn movement(&mut self) -> Vec2 {
        let Some(now) = cursor_position() else { return Vec2::ZERO };
        let delta = now - self.last;
        self.last = now;
        if (now - self.center).abs().max_element() > self.reach {
            self.recenter();
        }
        delta.as_vec2()
    }

    fn recenter(&mut self) {
        set_cursor_position(self.center);
        // Read again: at screen edges the system may have corrected it.
        self.last = cursor_position().unwrap_or(self.center);
    }
}

impl Drop for CapturedCursor {
    fn drop(&mut self) {
        set_cursor_position(self.home);
        // SAFETY: rebalances the call of `take`.
        unsafe { windows::Win32::UI::WindowsAndMessaging::ShowCursor(true) };
    }
}

/// Cursor position on the screen, in physical pixels.
pub fn cursor_position() -> Option<IVec2> {
    let mut point = windows::Win32::Foundation::POINT::default();
    // SAFETY: `point` is a valid structure to fill in.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) }.ok().map(|_| IVec2::new(point.x, point.y))
}

fn set_cursor_position(to: IVec2) {
    // SAFETY: no precondition. It fails only with the desktop locked.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(to.x, to.y) };
}

/// Gives the keyboard back to the editor window that hosts the game, if it now belongs to the game.
pub fn focus_editor(child: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor};
    // SAFETY: read only.
    let root = unsafe { GetAncestor(hwnd(child), GA_ROOT) };
    if is_focused(child) && !root.is_invalid() && root != hwnd(child) {
        give_keyboard(root);
    }
}

/// `true` if the editor window that hosts the game is in the foreground.
/// With the keyboard on the game Windows reports the game's window as the
/// foreground one, which is a child: the roots are compared.
pub fn in_foreground(child: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetForegroundWindow};
    // SAFETY: reads only.
    unsafe { GetAncestor(hwnd(child), GA_ROOT) == GetAncestor(GetForegroundWindow(), GA_ROOT) }
}

pub fn hwnd_of(handle: &RawHandleWrapper) -> Option<isize> {
    match handle.get_window_handle() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

/// Makes `child` a child of `parent`. It can be called again to move it to
/// another window (for example a floating editor window).
pub fn attach(child: isize, parent: isize) -> windows::core::Result<()> {
    // SAFETY: `child` is the live window of this process; `parent` comes
    // from the editor and, if it is no longer valid, the calls fail with no other effect.
    unsafe {
        if !IsWindow(Some(hwnd(parent))).as_bool() {
            return Err(windows::core::Error::from_win32());
        }
        SetParent(hwnd(child), Some(hwnd(parent)))?;
    }
    ensure_child_style(child);
    Ok(())
}

/// The window `child` is attached to now, if any.
pub fn current_parent(child: isize) -> Option<isize> {
    // SAFETY: `child` is the live window of this process.
    unsafe { GetParent(hwnd(child)).ok().map(|parent| parent.0 as isize) }
}

/// winit recomputes the window style at every state change (for example
/// when it becomes visible) and removes `WS_CHILD`. It must be called every frame:
/// it costs one style read and writes only if needed.
pub fn ensure_child_style(child: isize) {
    let child = hwnd(child);
    // SAFETY: `child` is the live window of this process.
    unsafe {
        let style = GetWindowLongPtrW(child, GWL_STYLE) as u32;
        let wanted = (style & !(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0)) | WS_CHILD.0 | WS_CLIPSIBLINGS.0;
        if style == wanted {
            return;
        }
        SetWindowLongPtrW(child, GWL_STYLE, wanted as isize);
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        if let Err(err) = SetWindowPos(child, None, 0, 0, 0, 0, flags) {
            bevy::log::warn!("updating the viewport window style failed: {err}");
        }
    }
}

pub fn set_bounds(child: isize, bounds: ViewportBounds) {
    // SAFETY: `child` is the live window of this process.
    let result = unsafe {
        SetWindowPos(
            hwnd(child),
            None,
            bounds.x,
            bounds.y,
            bounds.width.max(1) as i32,
            bounds.height.max(1) as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    if let Err(err) = result {
        bevy::log::warn!("SetWindowPos on the viewport failed: {err}");
    }
}

/// Shows or hides the game window.
///
/// "Hidden" means moved out of the visible area of the parent, not
/// `SW_HIDE`: a hidden window no longer receives redraw requests, and
/// Bevy (which updates the world on every redraw) would stop,
/// no longer answering BRP either. This way the game keeps running and the
/// surface size does not change.
pub fn place(child: isize, bounds: ViewportBounds, shown: bool) {
    if shown {
        set_bounds(child, bounds);
    } else {
        let hidden = ViewportBounds {
            x: -(bounds.width.max(1) as i32) - 4096,
            y: -(bounds.height.max(1) as i32) - 4096,
            ..bounds
        };
        set_bounds(child, hidden);
    }
}

/// Clips the window leaving the size as it is: the first `clip_height` rows
/// of pixels stay visible (below, the editor draws the Output Log
/// drawer) except the `holes` rectangles (x, y, width, height),
/// where the editor shows menus and notices. With neither, no clipping.
pub fn set_clip(child: isize, width: u32, height: u32, clip_height: Option<u32>, holes: &[[i32; 4]]) {
    // SAFETY: `child` is the live window of this process. If `SetWindowRgn`
    // succeeds, the region passes to the system; if it fails it must be freed here. The
    // hole region is always ours and is freed after being subtracted.
    unsafe {
        if clip_height.is_none() && holes.is_empty() {
            let _ = SetWindowRgn(hwnd(child), None, true);
            return;
        }
        let visible_height = clip_height.unwrap_or(height).min(height);
        let region = CreateRectRgn(0, 0, width.max(1) as i32, visible_height as i32);
        for &[x, y, w, h] in holes {
            let cut = CreateRectRgn(x, y, x + w, y + h);
            CombineRgn(Some(region), Some(region), Some(cut), RGN_DIFF);
            let _ = DeleteObject(HGDIOBJ(cut.0));
        }
        if SetWindowRgn(hwnd(child), Some(region), true) == 0 {
            let _ = DeleteObject(HGDIOBJ(region.0));
            bevy::log::warn!("SetWindowRgn on the viewport failed");
        }
    }
}

/// True if the window and all its ancestors are visible: a child of a
/// hidden parent does not show and does not receive redraws.
pub fn is_visible(window: isize) -> bool {
    // SAFETY: `IsWindowVisible` accepts any HWND, even one no longer valid.
    unsafe { IsWindowVisible(hwnd(window)).as_bool() }
}

/// The window must not stay hidden by `SW_HIDE` (see [`place`]).
pub fn ensure_shown(child: isize) {
    // SAFETY: `child` is the live window of this process.
    unsafe {
        if !IsWindowVisible(hwnd(child)).as_bool() {
            let _ = ShowWindow(hwnd(child), SW_SHOWNA);
        }
    }
}
