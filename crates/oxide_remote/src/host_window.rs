//! Win32: finestra di gioco come figlia di una finestra dell'editor.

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

/// Dà il focus della tastiera a `child`. La finestra del gioco è figlia di
/// una finestra di un altro processo: Windows non le passa il focus quando
/// la si clicca (attiva la finestra dell'editor, che lo tiene per sé), quindi
/// i tasti finirebbero all'editor.
pub fn focus(child: isize) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    // SAFETY: `child` è la finestra viva di questo processo; le code di input
    // dei due processi sono collegate da `SetParent`, quindi `SetFocus` è lecita.
    unsafe {
        if GetFocus() != hwnd(child) {
            let _ = SetFocus(Some(hwnd(child)));
        }
    }
}

/// Ridà la tastiera alla finestra dell'editor che ospita il gioco, se ora è del gioco.
pub fn focus_editor(child: isize) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor};
    // SAFETY: come `focus`; la radice è la finestra dell'editor, con la coda collegata.
    unsafe {
        let root = GetAncestor(hwnd(child), GA_ROOT);
        if GetFocus() == hwnd(child) && !root.is_invalid() && root != hwnd(child) {
            let _ = SetFocus(Some(root));
        }
    }
}

/// `true` se la finestra dell'editor che ospita il gioco è in primo piano.
pub fn in_foreground(child: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetForegroundWindow};
    // SAFETY: sole letture.
    unsafe { GetAncestor(hwnd(child), GA_ROOT) == GetForegroundWindow() }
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
            bevy::log::warn!("updating the viewport window style failed: {err}");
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
        bevy::log::warn!("SetWindowPos on the viewport failed: {err}");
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

/// Ritaglia la finestra lasciando la dimensione com'è: restano visibili le
/// prime `clip_height` righe di pixel (sotto, l'editor disegna il cassetto
/// dell'Output Log) tranne i rettangoli `holes` (x, y, larghezza, altezza),
/// dove l'editor mostra menu e avvisi. Senza né l'uno né gli altri, nessun ritaglio.
pub fn set_clip(child: isize, width: u32, height: u32, clip_height: Option<u32>, holes: &[[i32; 4]]) {
    // SAFETY: `child` è la finestra viva di questo processo. Se `SetWindowRgn`
    // riesce, la regione passa al sistema; se fallisce va liberata qui. La
    // regione del buco è sempre nostra e si libera dopo averla sottratta.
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

/// Vera se la finestra e tutti i suoi antenati sono visibili: una figlia di un
/// genitore nascosto non compare e non riceve ridisegni.
pub fn is_visible(window: isize) -> bool {
    // SAFETY: `IsWindowVisible` accetta qualunque HWND, anche non più valido.
    unsafe { IsWindowVisible(hwnd(window)).as_bool() }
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
