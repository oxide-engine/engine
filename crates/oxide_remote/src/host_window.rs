//! Win32: finestra di gioco come figlia di una finestra dell'editor.

use bevy::window::RawHandleWrapper;
use oxide_protocol::ViewportBounds;
use raw_window_handle::RawWindowHandle;
use std::ffi::c_void;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetParent, GetWindowLongPtrW, IsWindow, IsWindowVisible, SW_SHOWNA, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetParent, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, WS_CAPTION, WS_CHILD, WS_CLIPSIBLINGS, WS_POPUP, WS_THICKFRAME,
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

/// Rende `child` figlia di `parent`. Si può richiamare per spostarla in
/// un'altra finestra (per esempio una finestra flottante dell'editor).
pub fn attach(child: isize, parent: isize) -> windows::core::Result<()> {
    // SAFETY: `child` è la finestra viva di questo processo; `parent` arriva
    // dall'editor e, se non è più valido, le chiamate falliscono senza altri effetti.
    unsafe {
        if !IsWindow(Some(hwnd(parent))).as_bool() {
            return Err(windows::core::Error::from_win32());
        }
        SetParent(hwnd(child), Some(hwnd(parent)))?;
    }
    ensure_child_style(child);
    Ok(())
}

/// La finestra a cui `child` è agganciata ora, se c'è.
pub fn current_parent(child: isize) -> Option<isize> {
    // SAFETY: `child` è la finestra viva di questo processo.
    unsafe { GetParent(hwnd(child)).ok().map(|parent| parent.0 as isize) }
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

/// Mostra o nasconde la finestra di gioco.
///
/// "Nascosta" vuol dire spostata fuori dall'area visibile del genitore, non
/// `SW_HIDE`: una finestra nascosta non riceve più richieste di ridisegno, e
/// Bevy (che aggiorna il mondo a ogni ridisegno) si fermerebbe smettendo di
/// rispondere anche al BRP. Così il gioco continua a girare e la dimensione
/// della superficie non cambia.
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

/// La finestra non deve restare nascosta da `SW_HIDE` (vedi [`place`]).
pub fn ensure_shown(child: isize) {
    // SAFETY: `child` è la finestra viva di questo processo.
    unsafe {
        if !IsWindowVisible(hwnd(child)).as_bool() {
            let _ = ShowWindow(hwnd(child), SW_SHOWNA);
        }
    }
}
