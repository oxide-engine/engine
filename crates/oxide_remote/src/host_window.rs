//! Win32: finestra di gioco come figlia di una finestra dell'editor.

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

/// Dà la tastiera a `child`. La finestra del gioco è figlia di una finestra di
/// un altro processo, con una coda di input sua: `SetFocus` sposterebbe il focus
/// dentro la coda del gioco, mentre i tasti vanno a quella in primo piano.
pub fn focus(child: isize) {
    // Mai davanti a un'altra applicazione.
    if in_foreground(child) && !is_focused(child) {
        give_keyboard(hwnd(child));
    }
}

/// La tastiera è di `child` adesso.
pub fn is_focused(child: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GUITHREADINFO, GetGUIThreadInfo};
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: `info` è una struttura valida da riempire; 0 è il thread in primo piano.
    unsafe { GetGUIThreadInfo(0, &mut info) }.is_ok() && info.hwndFocus == hwnd(child)
}

/// Porta la tastiera alla finestra dell'editor o a quella del gioco, con
/// l'editor già in primo piano. Collegare le code di input dei due processi
/// basterebbe, ma un gioco bloccato bloccherebbe anche l'editor.
fn give_keyboard(to: HWND) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
    use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
    // Può cambiare la finestra in primo piano solo il processo che ha ricevuto
    // l'ultimo input: uno vuoto (non muove e non preme niente) basta.
    let nothing = INPUT { r#type: INPUT_MOUSE, ..Default::default() };
    // SAFETY: strutture valide; su una finestra chiusa la chiamata fallisce.
    unsafe {
        SendInput(&[nothing], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(to);
    }
}

/// Un pulsante del mouse è premuto adesso, anche fuori dalla nostra finestra.
pub fn any_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    // SAFETY: sola lettura.
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|button| unsafe { GetAsyncKeyState(i32::from(button.0)) } as u16 & 0x8000 != 0)
}

/// Il cursore è sull'editor che ospita `child`, ma non su `child` (le parti
/// ritagliate, dove si vedono i menu, sono dell'editor).
pub fn cursor_on_editor(child: isize) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};
    let Some(at) = cursor_position() else { return false };
    // SAFETY: sole letture.
    unsafe {
        let under = WindowFromPoint(POINT { x: at.x, y: at.y });
        under != hwnd(child) && GetAncestor(under, GA_ROOT) == GetAncestor(hwnd(child), GA_ROOT)
    }
}

/// Il mouse preso per guardarsi intorno: cursore nascosto e spostamento senza
/// limiti. Il cursore vero sta vicino al centro della finestra e ci torna
/// quando se ne allontana. Distruggerlo rimette il cursore com'era e dov'era:
/// vale per ogni modo in cui il volo può finire. Si crea e si distrugge sul
/// thread della finestra.
pub struct CapturedCursor {
    home: IVec2,
    center: IVec2,
    last: IVec2,
    /// Oltre questa distanza dal centro il cursore ci torna.
    reach: i32,
}

impl CapturedCursor {
    pub fn take(child: isize) -> Option<Self> {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, ShowCursor};
        let home = cursor_position()?;
        let mut rect = RECT::default();
        // SAFETY: `rect` è una struttura valida da riempire.
        unsafe { GetWindowRect(hwnd(child), &mut rect) }.ok()?;
        let mut cursor = Self {
            home,
            center: IVec2::new((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2),
            last: home,
            reach: ((rect.right - rect.left).min(rect.bottom - rect.top) / 4).max(8),
        };
        // SAFETY: il contatore di `ShowCursor` si riequilibra in `drop`; se il
        // processo muore Windows toglie da solo il nostro contributo.
        unsafe { ShowCursor(false) };
        cursor.recenter();
        Some(cursor)
    }

    /// Di quanto si è mosso il mouse dall'ultima volta.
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
        // Riletta: ai bordi degli schermi il sistema può averla corretta.
        self.last = cursor_position().unwrap_or(self.center);
    }
}

impl Drop for CapturedCursor {
    fn drop(&mut self) {
        set_cursor_position(self.home);
        // SAFETY: riequilibra la chiamata di `take`.
        unsafe { windows::Win32::UI::WindowsAndMessaging::ShowCursor(true) };
    }
}

/// Posizione del cursore sullo schermo, in pixel fisici.
pub fn cursor_position() -> Option<IVec2> {
    let mut point = windows::Win32::Foundation::POINT::default();
    // SAFETY: `point` è una struttura valida da riempire.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) }.ok().map(|_| IVec2::new(point.x, point.y))
}

fn set_cursor_position(to: IVec2) {
    // SAFETY: nessuna precondizione. Fallisce solo con il desktop bloccato.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(to.x, to.y) };
}

/// Ridà la tastiera alla finestra dell'editor che ospita il gioco, se ora è del gioco.
pub fn focus_editor(child: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor};
    // SAFETY: sola lettura.
    let root = unsafe { GetAncestor(hwnd(child), GA_ROOT) };
    if is_focused(child) && !root.is_invalid() && root != hwnd(child) {
        give_keyboard(root);
    }
}

/// `true` se la finestra dell'editor che ospita il gioco è in primo piano.
/// Con la tastiera al gioco Windows dà come finestra in primo piano quella del
/// gioco, che è figlia: si confrontano le radici.
pub fn in_foreground(child: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetForegroundWindow};
    // SAFETY: sole letture.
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
/// dell'Output Log) tranne il rettangolo `hole` (x, y, larghezza, altezza),
/// dove l'editor mostra un menu. Senza né l'uno né l'altro, nessun ritaglio.
pub fn set_clip(child: isize, width: u32, height: u32, clip_height: Option<u32>, hole: Option<[i32; 4]>) {
    // SAFETY: `child` è la finestra viva di questo processo. Se `SetWindowRgn`
    // riesce, la regione passa al sistema; se fallisce va liberata qui. La
    // regione del buco è sempre nostra e si libera dopo averla sottratta.
    unsafe {
        if clip_height.is_none() && hole.is_none() {
            let _ = SetWindowRgn(hwnd(child), None, true);
            return;
        }
        let visible_height = clip_height.unwrap_or(height).min(height);
        let region = CreateRectRgn(0, 0, width.max(1) as i32, visible_height as i32);
        if let Some([x, y, w, h]) = hole {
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
