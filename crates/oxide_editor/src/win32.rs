//! Le poche chiamate Win32 che GPUI non espone: dove sta il cursore, quale
//! finestra c'è sotto, e lo spostamento d'emergenza della finestra di gioco.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GA_ROOT, GetAncestor, GetClientRect, GetCursorPos, GetParent, GetWindowThreadProcessId, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SetParent, SetWindowPos, WindowFromPoint,
};
use windows::core::BOOL;

pub fn hwnd_of(window: &Window) -> Option<isize> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

/// Posizione del cursore sullo schermo, in pixel fisici.
pub fn cursor_position() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: `point` è un buffer valido per tutta la chiamata.
    unsafe { GetCursorPos(&mut point).ok()? };
    Some((point.x, point.y))
}

/// La finestra di primo livello sotto un punto dello schermo. Una finestra
/// figlia (come quella del gioco) conta come la finestra che la contiene.
pub fn top_level_window_at(x: i32, y: i32) -> Option<isize> {
    // SAFETY: funzioni senza precondizioni oltre a un punto valido.
    unsafe {
        let window = WindowFromPoint(POINT { x, y });
        if window.is_invalid() {
            return None;
        }
        let root = GetAncestor(window, GA_ROOT);
        (!root.is_invalid()).then_some(root.0 as isize)
    }
}

/// Angolo dell'area client della finestra, in pixel fisici di schermo.
pub fn client_origin(window: isize) -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: `window` è una finestra di questo processo; `point` è valido.
    unsafe { ClientToScreen(hwnd(window), &mut point).ok().ok()? };
    Some((point.x, point.y))
}

/// L'area client della finestra in pixel fisici di schermo: `(x, y, larghezza, altezza)`.
pub fn client_rect(window: isize) -> Option<(i32, i32, i32, i32)> {
    let (x, y) = client_origin(window)?;
    let mut rect = Default::default();
    // SAFETY: `window` è una finestra di questo processo; `rect` è valido.
    unsafe { GetClientRect(hwnd(window), &mut rect).ok()? };
    Some((x, y, rect.right - rect.left, rect.bottom - rect.top))
}

/// Il tasto sinistro del mouse è premuto adesso (anche fuori dalle nostre finestre).
pub fn left_button_down() -> bool {
    // SAFETY: nessuna precondizione.
    unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) as u16 & 0x8000 != 0 }
}

/// Fattore di scala di sistema: GPUI esprime le coordinate delle finestre in
/// pixel logici a questa scala.
pub fn system_scale_factor() -> f32 {
    // SAFETY: nessuna precondizione.
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// L'area di lavoro (lo schermo senza la barra delle applicazioni) del
/// monitor più vicino al punto, in pixel fisici: `(sinistra, alto, destra, basso)`.
pub fn work_area_near(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    // SAFETY: con MONITOR_DEFAULTTONEAREST il monitor esiste sempre; `info`
    // è inizializzato con la sua dimensione come chiede l'API.
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let area = info.rcWork;
        Some((area.left, area.top, area.right, area.bottom))
    }
}

/// Fattore di scala della finestra (1,25 su uno schermo a 120 DPI).
pub fn scale_factor(window: isize) -> f32 {
    // SAFETY: con un HWND non valido restituisce 0, gestito sotto.
    let dpi = unsafe { GetDpiForWindow(hwnd(window)) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// Prima di distruggere una finestra dell'editor sposta le finestre figlie di
/// altri processi (il gioco) nella finestra `rescue_to`, fuori vista:
/// distruggere il genitore distruggerebbe anche loro.
pub fn rescue_foreign_children(window: isize, rescue_to: isize) {
    let mut foreign: Vec<isize> = Vec::new();
    unsafe extern "system" fn collect(child: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` è il puntatore al Vec passato sotto, vivo per tutta
        // l'enumerazione.
        let foreign = unsafe { &mut *(data.0 as *mut Vec<isize>) };
        foreign.push(child.0 as isize);
        BOOL(1)
    }
    // SAFETY: il callback rispetta la firma richiesta e `foreign` vive più
    // dell'enumerazione, che è sincrona.
    unsafe {
        let _ = EnumChildWindows(Some(hwnd(window)), Some(collect), LPARAM(&mut foreign as *mut _ as isize));
    }
    let own_process = std::process::id();
    for child in foreign {
        let child_hwnd = hwnd(child);
        // SAFETY: chiamate su finestre esistenti; se nel frattempo sono
        // sparite falliscono senza effetti.
        unsafe {
            // Solo le figlie dirette: le nipoti seguono il loro genitore.
            if GetParent(child_hwnd).ok().map(|parent| parent.0 as isize) != Some(window) {
                continue;
            }
            let mut process = 0u32;
            GetWindowThreadProcessId(child_hwnd, Some(&mut process));
            if process == own_process {
                continue;
            }
            let _ = SetParent(child_hwnd, Some(hwnd(rescue_to)));
            // Fuori vista ma non nascosta: una finestra nascosta non riceve
            // ridisegni e Bevy smetterebbe di aggiornarsi.
            let _ = SetWindowPos(child_hwnd, None, -20000, -20000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}
