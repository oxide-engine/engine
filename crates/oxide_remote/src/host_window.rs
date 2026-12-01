//! Win32: finestra di gioco come figlia della finestra dell'editor.

use bevy::window::RawHandleWrapper;
use raw_window_handle::RawWindowHandle;
use oxide_protocol::ViewportBounds;
use std::ffi::c_void;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetParent,
    SetWindowLongPtrW, SetWindowPos, WS_CAPTION, WS_CHILD, WS_CLIPSIBLINGS, WS_POPUP, WS_THICKFRAME,
};

pub fn hwnd_of(handle: &RawHandleWrapper) -> Option<isize> {
    match handle.get_window_handle() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

pub fn attach(child: isize, parent: isize) -> windows::core::Result<()> {
    // SAFETY: `child` è la finestra viva di questo processo; `parent` arriva
    // dall'editor e, se non è più valido, SetParent fallisce senza altri effetti.
    unsafe { SetParent(hwnd(child), Some(hwnd(parent)))? };
    ensure_child_style(child);
    Ok(())
}

/// winit ricalcola lo stile della finestra a ogni cambio di stato (per esempio
/// quando diventa visibile) e toglie `WS_CHILD`. Va richiamata ogni frame:
/// costa una lettura dello stile e scrive solo se serve.
pub fn ensure_child_style(child: isize) {
    let child = hwnd(child);
    // SAFETY: `child` è la finestra viva di questo processo.
    unsafe {
        let style = GetWindowLongPtrW(child, GWL_STYLE) as u32;
        let wanted = (style & !(WS_POPUP.0 | WS_CAPTION.0 | WS_THICKFRAME.0)) | WS_CHILD.0 | WS_CLIPSIBLINGS.0;
        if style == wanted {
            return;
        }
        SetWindowLongPtrW(child, GWL_STYLE, wanted as isize);
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        if let Err(err) = SetWindowPos(child, None, 0, 0, 0, 0, flags) {
            bevy::log::warn!("aggiornamento dello stile del viewport fallito: {err}");
        }
    }
}

pub fn set_bounds(child: isize, bounds: ViewportBounds) {
    // SAFETY: `child` è la finestra viva di questo processo.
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
        bevy::log::warn!("SetWindowPos sul viewport fallita: {err}");
    }
}
