//! Le poche chiamate Win32 che GPUI non espone: dove sta il cursore, quale
//! finestra c'è sotto, le finestre del gioco ospitate in una nostra finestra, le catture.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GA_ROOT, GetAncestor, GetClientRect, GetCursorPos, GetParent, GetWindowThreadProcessId, SWP_NOACTIVATE,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WindowFromPoint,
};
use windows::core::BOOL;

/// The lines one mouse wheel notch scrolls (Windows' mouse settings, 3 by
/// default). GPUI multiplies wheel notches by it.
pub fn wheel_scroll_lines() -> f32 {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETWHEELSCROLLLINES, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    let mut lines: u32 = 3;
    // SAFETY: SPI_GETWHEELSCROLLLINES writes one u32 to the pointer.
    let read = unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, Some(std::ptr::from_mut(&mut lines).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) };
    // `u32::MAX` means "a page per notch".
    if read.is_err() || lines == 0 || lines == u32::MAX { 3. } else { lines as f32 }
}

pub fn hwnd_of(window: &Window) -> Option<isize> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

/// Manda dei file nel Cestino di Windows.
pub fn recycle(files: &[std::path::PathBuf]) -> anyhow::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    if files.is_empty() {
        return Ok(());
    }
    // I percorsi uno dopo l'altro, e uno zero in più alla fine.
    let mut from: Vec<u16> = Vec::new();
    for file in files {
        from.extend(std::path::absolute(file)?.as_os_str().encode_wide().chain([0]));
    }
    from.push(0);
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(from.as_ptr()),
        // Dove un Cestino non c'è, Windows chiede prima di cancellare davvero.
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    // SAFETY: `operation` e il testo a cui punta vivono per tutta la chiamata.
    let code = unsafe { SHFileOperationW(&mut operation) };
    anyhow::ensure!(code == 0 && !operation.fAnyOperationsAborted.as_bool(), "Windows could not move the file to the Recycle Bin ({code})");
    Ok(())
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

/// Le finestre figlie dirette di `window` che appartengono ad altri processi
/// (il gioco).
///
/// L'editor non può spostarle da sé: `SetParent` chiamata da un processo
/// diverso da quello che possiede la finestra fallisce senza errore (il
/// genitore resta quello di prima). Può solo chiedere al gioco di spostarsi
/// e aspettare che lo faccia; vedi `Workspace::close_floating`.
pub fn foreign_children(window: isize) -> Vec<isize> {
    let mut all: Vec<isize> = Vec::new();
    unsafe extern "system" fn collect(child: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` è il puntatore al Vec passato sotto, vivo per tutta
        // l'enumerazione.
        let all = unsafe { &mut *(data.0 as *mut Vec<isize>) };
        all.push(child.0 as isize);
        BOOL(1)
    }
    // SAFETY: il callback rispetta la firma richiesta e `all` vive più
    // dell'enumerazione, che è sincrona.
    unsafe {
        let _ = EnumChildWindows(Some(hwnd(window)), Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    let own_process = std::process::id();
    all.into_iter()
        .filter(|child| is_child_of(*child, window))
        .filter(|child| {
            let mut process = 0u32;
            // SAFETY: lettura su una finestra esistente; se è sparita il pid resta 0.
            unsafe { GetWindowThreadProcessId(hwnd(*child), Some(&mut process)) };
            process != 0 && process != own_process
        })
        .collect()
}

/// `child` esiste ed è figlia diretta di `parent`.
pub fn is_child_of(child: isize, parent: isize) -> bool {
    // SAFETY: solo letture; con handle non validi falliscono.
    unsafe { GetParent(hwnd(child)).ok().map(|current| current.0 as isize) == Some(parent) }
}

/// Sposta una finestra di questo processo fuori dallo schermo senza
/// nasconderla: le figlie di altri processi continuano a ridisegnarsi.
pub fn move_off_screen(window: isize) {
    // SAFETY: `window` è una finestra di questo processo.
    unsafe {
        let _ = SetWindowPos(hwnd(window), None, -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Cattura la finestra (anche se coperta, con il contenuto DirectX e le
/// finestre figlie del gioco) e la salva in PNG. Restituisce la dimensione in
/// pixel fisici. Va chiamata fuori dal thread UI: `PrintWindow` aspetta che la
/// finestra si ridisegni.
pub fn capture_png(window: isize, path: &std::path::Path) -> anyhow::Result<(u32, u32)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    /// `PW_RENDERFULLCONTENT`: include il contenuto composto da DirectX.
    const PW_RENDERFULLCONTENT: u32 = 2;

    let target = hwnd(window);
    let mut rect = RECT::default();
    // SAFETY: tutte le risorse GDI create qui vengono rilasciate prima di uscire.
    let pixels = unsafe {
        GetWindowRect(target, &mut rect)?;
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        anyhow::ensure!(width > 0 && height > 0, "the window has no area");
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap.into());
        let printed = PrintWindow(target, memory, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negativo: righe dall'alto in basso.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        SelectObject(memory, previous);
        let lines = GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        anyhow::ensure!(printed, "PrintWindow failed");
        anyhow::ensure!(lines == height, "GetDIBits failed");
        (width as u32, height as u32, pixels)
    };
    let (width, height, mut pixels) = pixels;
    // BGRA → RGBA opaco.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok((width, height))
}

/// Data e ora locali per i nomi dei file (`20261202-231500`).
pub fn local_timestamp() -> String {
    // SAFETY: GetLocalTime riempie la struttura e non fallisce.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// The other editors running from the same executable: an update replaces it,
/// so they have to close. They are asked through a named event, not killed:
/// each one can still ask about its unsaved changes.
pub struct AppInstances(windows::Win32::Foundation::HANDLE);

static ASKING_OTHERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl AppInstances {
    /// `None` when the event cannot be created.
    pub fn listen() -> Option<Self> {
        use windows::Win32::System::Threading::CreateEventW;
        use windows::core::HSTRING;
        // One event for each installation: editors built from the sources, or
        // installed elsewhere, are not involved.
        let exe = std::env::current_exe().ok()?.to_string_lossy().to_lowercase();
        let name = HSTRING::from(format!("Local\\OxideEngine-close-{}", blake3::hash(exe.as_bytes()).to_hex()));
        // SAFETY: plain call; the handle is closed on drop.
        unsafe { CreateEventW(None, true, false, &name) }.ok().map(Self)
    }

    /// Another editor asked this one to close.
    pub fn close_requested(&self) -> bool {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        use windows::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: the handle is valid until drop.
        let signaled = unsafe { WaitForSingleObject(self.0, 0) } == WAIT_OBJECT_0;
        signaled && !ASKING_OTHERS.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Asks the others to close. Blocks for a moment: the event stays on long
    /// enough for all of them to see it.
    pub fn close_others() {
        use windows::Win32::System::Threading::{ResetEvent, SetEvent};
        let Some(instances) = Self::listen() else { return };
        ASKING_OTHERS.store(true, std::sync::atomic::Ordering::Relaxed);
        // SAFETY: the handle is valid until drop.
        unsafe {
            let _ = SetEvent(instances.0);
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let _ = ResetEvent(instances.0);
        }
        ASKING_OTHERS.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// How many other processes run this executable.
    pub fn others() -> usize {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
        };
        let Ok(exe) = std::env::current_exe() else { return 0 };
        let Some(name) = exe.file_name().map(|name| name.to_string_lossy().to_lowercase()) else { return 0 };
        let path = exe.to_string_lossy().to_lowercase();
        let mut count = 0;
        // SAFETY: the entry is initialized with its size; the snapshot is closed here.
        unsafe {
            let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return 0 };
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            while more {
                let length = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                if entry.th32ProcessID != std::process::id()
                    && String::from_utf16_lossy(&entry.szExeFile[..length]).to_lowercase() == name
                    && process_path(entry.th32ProcessID).is_some_and(|other| other.to_lowercase() == path)
                {
                    count += 1;
                }
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
        count
    }
}

impl Drop for AppInstances {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and not used any more.
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

fn process_path(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer and its length match; the handle is closed here.
    let found = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let found = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, windows::core::PWSTR(buffer.as_mut_ptr()), &mut length);
        let _ = CloseHandle(process);
        found
    };
    found.ok().map(|()| String::from_utf16_lossy(&buffer[..length as usize]))
}
