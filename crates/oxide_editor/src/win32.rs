//! The few Win32 calls that GPUI does not expose: where the cursor is, which
//! window is under it, the game windows hosted in a window of ours, the captures.

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, LPARAM, POINT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GA_ROOT, GetAncestor, GetClientRect, GetCursorPos, GetParent, GetWindowThreadProcessId, IsWindowVisible,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WindowFromPoint,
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

/// Sends files to the Windows Recycle Bin.
pub fn recycle(files: &[std::path::PathBuf]) -> anyhow::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    if files.is_empty() {
        return Ok(());
    }
    // The paths one after the other, and one extra zero at the end.
    let mut from: Vec<u16> = Vec::new();
    for file in files {
        from.extend(std::path::absolute(file)?.as_os_str().encode_wide().chain([0]));
    }
    from.push(0);
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(from.as_ptr()),
        // Where there is no Recycle Bin, Windows asks before really deleting.
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING).0 as u16,
        ..Default::default()
    };
    // SAFETY: `operation` and the text it points to live for the whole call.
    let code = unsafe { SHFileOperationW(&mut operation) };
    anyhow::ensure!(code == 0 && !operation.fAnyOperationsAborted.as_bool(), "Windows could not move the file to the Recycle Bin ({code})");
    Ok(())
}

/// Position of the cursor on the screen, in physical pixels.
pub fn cursor_position() -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: `point` is a valid buffer for the whole call.
    unsafe { GetCursorPos(&mut point).ok()? };
    Some((point.x, point.y))
}

/// The top-level window under a screen point. A child window
/// (like the game one) counts as the window that contains it.
pub fn top_level_window_at(x: i32, y: i32) -> Option<isize> {
    // SAFETY: functions without preconditions besides a valid point.
    unsafe {
        let window = WindowFromPoint(POINT { x, y });
        if window.is_invalid() {
            return None;
        }
        let root = GetAncestor(window, GA_ROOT);
        (!root.is_invalid()).then_some(root.0 as isize)
    }
}

/// Corner of the client area of the window, in physical screen pixels.
pub fn client_origin(window: isize) -> Option<(i32, i32)> {
    let mut point = POINT::default();
    // SAFETY: `window` is a window of this process; `point` is valid.
    unsafe { ClientToScreen(hwnd(window), &mut point).ok().ok()? };
    Some((point.x, point.y))
}

/// The corner of the whole window, borders included: where `editor.screenshot` begins.
pub fn window_origin(window: isize) -> Option<(i32, i32)> {
    let mut rect = Default::default();
    // SAFETY: `window` is a window of this process; `rect` is valid.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd(window), &mut rect).ok()? };
    Some((rect.left, rect.top))
}

/// The client area of the window in physical screen pixels: `(x, y, width, height)`.
pub fn client_rect(window: isize) -> Option<(i32, i32, i32, i32)> {
    let (x, y) = client_origin(window)?;
    let mut rect = Default::default();
    // SAFETY: `window` is a window of this process; `rect` is valid.
    unsafe { GetClientRect(hwnd(window), &mut rect).ok()? };
    Some((x, y, rect.right - rect.left, rect.bottom - rect.top))
}

/// Closes the editor: the loop of the messages ends, and then what waits for it
/// (`App::on_app_quit`).
///
/// Not `App::quit`: it ends with `PostQuitMessage`, which comes only when no other message waits,
/// and the work of GPUI is made of messages. While there is always more of it the editor would
/// stay open. This one takes its turn with the others.
pub fn quit(cx: &mut gpui::App) {
    if !post_quit() {
        cx.quit();
    }
}

fn post_quit() -> bool {
    use windows::Win32::Foundation::WPARAM;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
    // SAFETY: a message with no pointers, to this very thread, which is the one of the interface.
    unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_QUIT, WPARAM(0), LPARAM(0)).is_ok() }
}

/// The left mouse button is pressed now (even outside our windows).
pub fn left_button_down() -> bool {
    // SAFETY: no preconditions.
    unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) as u16 & 0x8000 != 0 }
}

/// A key of the keyboard is held now: `key` is a letter or a digit
/// (the virtual-key codes of `A`–`Z` and `0`–`9` are their ASCII codes).
pub fn key_down(key: char) -> bool {
    let key = key.to_ascii_uppercase();
    if !key.is_ascii_alphanumeric() {
        return false;
    }
    // SAFETY: no preconditions.
    unsafe { GetAsyncKeyState(key as i32) as u16 & 0x8000 != 0 }
}

/// System scale factor: GPUI expresses the window coordinates in
/// logical pixels at this scale.
pub fn system_scale_factor() -> f32 {
    // SAFETY: no preconditions.
    let dpi = unsafe { GetDpiForSystem() };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// The work area (the screen without the taskbar) of the
/// monitor nearest to the point, in physical pixels: `(left, top, right, bottom)`.
pub fn work_area_near(x: i32, y: i32) -> Option<(i32, i32, i32, i32)> {
    // SAFETY: with MONITOR_DEFAULTTONEAREST the monitor always exists; `info`
    // is initialized with its size as the API requires.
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

/// Scale factor of the window (1.25 on a 120 DPI screen).
pub fn scale_factor(window: isize) -> f32 {
    // SAFETY: with an invalid HWND it returns 0, handled below.
    let dpi = unsafe { GetDpiForWindow(hwnd(window)) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

/// The direct child windows of `window` that belong to other processes
/// (the game).
///
/// The editor cannot move them by itself: `SetParent` called by a process
/// other than the one that owns the window fails without an error (the
/// parent stays the previous one). It can only ask the game to move
/// and wait for it to do so; see `Workspace::close_floating`.
pub fn foreign_children(window: isize) -> Vec<isize> {
    let mut all: Vec<isize> = Vec::new();
    unsafe extern "system" fn collect(child: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the pointer to the Vec passed below, alive for the whole
        // enumeration.
        let all = unsafe { &mut *(data.0 as *mut Vec<isize>) };
        all.push(child.0 as isize);
        BOOL(1)
    }
    // SAFETY: the callback respects the required signature and `all` outlives the
    // enumeration, which is synchronous.
    unsafe {
        let _ = EnumChildWindows(Some(hwnd(window)), Some(collect), LPARAM(&mut all as *mut _ as isize));
    }
    let own_process = std::process::id();
    all.into_iter()
        .filter(|child| is_child_of(*child, window))
        .filter(|child| {
            let mut process = 0u32;
            // SAFETY: read on an existing window; if it vanished the pid stays 0.
            unsafe { GetWindowThreadProcessId(hwnd(*child), Some(&mut process)) };
            process != 0 && process != own_process
        })
        .collect()
}

/// `child` exists and is a direct child of `parent`.
pub fn is_child_of(child: isize, parent: isize) -> bool {
    // SAFETY: reads only; with invalid handles they fail.
    unsafe { GetParent(hwnd(child)).ok().map(|current| current.0 as isize) == Some(parent) }
}

/// Moves a window of this process off the screen without
/// hiding it: the children of other processes keep redrawing.
pub fn move_off_screen(window: isize) {
    // SAFETY: `window` is a window of this process.
    unsafe {
        let _ = SetWindowPos(hwnd(window), None, -32000, -32000, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// The window is on screen, also behind others.
pub fn is_visible(window: isize) -> bool {
    // SAFETY: reads only; with an invalid handle it is false.
    unsafe { IsWindowVisible(hwnd(window)).as_bool() }
}

/// Captures the window (even if covered, with the DirectX content and the
/// game child windows) and saves it as PNG. Returns the size in
/// physical pixels. It must be called outside the UI thread: `PrintWindow` waits for the
/// window to redraw.
pub fn capture_png(window: isize, path: &std::path::Path) -> anyhow::Result<(u32, u32)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject,
    };
    use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;

    /// `PW_RENDERFULLCONTENT`: includes the content composed by DirectX.
    const PW_RENDERFULLCONTENT: u32 = 2;

    let target = hwnd(window);
    // A hidden window that is asked to paint asks for it for ever, and no other window of the
    // editor is drawn again.
    anyhow::ensure!(is_visible(window), "the window is not on screen");
    let mut rect = RECT::default();
    // SAFETY: all the GDI resources created here are released before exiting.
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
                // Negative: rows from top to bottom.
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

/// The colour of a pixel of the screen (physical coordinates), whatever
/// window shows it: the editor, the game in the viewport, another program.
pub fn screen_pixel(x: i32, y: i32) -> Option<[u8; 3]> {
    use windows::Win32::Graphics::Gdi::{CLR_INVALID, GetDC, GetPixel, ReleaseDC};
    // SAFETY: the screen DC is released before returning.
    let color = unsafe {
        let screen = GetDC(None);
        let color = GetPixel(screen, x, y);
        ReleaseDC(None, screen);
        color
    };
    (color.0 != CLR_INVALID).then(|| [(color.0 & 0xff) as u8, ((color.0 >> 8) & 0xff) as u8, ((color.0 >> 16) & 0xff) as u8])
}

/// The eyedropper of the colour picker: while it is on, the next left click
/// anywhere on the screen is taken (it does not reach the window under it,
/// the game included) and its point is kept; a right click cancels.
pub mod eyedropper {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, Ordering};
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, HHOOK, MSLLHOOKSTRUCT, SetWindowsHookExW, UnhookWindowsHookEx, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONDOWN,
        WM_RBUTTONUP,
    };

    /// What happened since [`start`].
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Outcome {
        Waiting,
        /// Left click at this screen point (physical pixels).
        Picked(i32, i32),
        Cancelled,
    }

    const WAITING: u8 = 0;
    const PICKED: u8 = 1;
    const CANCELLED: u8 = 2;

    static ACTIVE: AtomicBool = AtomicBool::new(false);
    static STATE: AtomicU8 = AtomicU8::new(WAITING);
    static X: AtomicI32 = AtomicI32::new(0);
    static Y: AtomicI32 = AtomicI32::new(0);
    /// The release of the click that ended the pick is swallowed too.
    static SWALLOW_UP: AtomicU8 = AtomicU8::new(0);
    static HOOK: Mutex<Option<isize>> = Mutex::new(None);

    unsafe extern "system" fn hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let message = wparam.0 as u32;
            if ACTIVE.load(Ordering::Relaxed) {
                match message {
                    WM_LBUTTONDOWN => {
                        // SAFETY: for WH_MOUSE_LL `lparam` points to an MSLLHOOKSTRUCT.
                        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
                        X.store(info.pt.x, Ordering::Relaxed);
                        Y.store(info.pt.y, Ordering::Relaxed);
                        STATE.store(PICKED, Ordering::Relaxed);
                        ACTIVE.store(false, Ordering::Relaxed);
                        SWALLOW_UP.store(1, Ordering::Relaxed);
                        return LRESULT(1);
                    }
                    WM_RBUTTONDOWN => {
                        STATE.store(CANCELLED, Ordering::Relaxed);
                        ACTIVE.store(false, Ordering::Relaxed);
                        SWALLOW_UP.store(2, Ordering::Relaxed);
                        return LRESULT(1);
                    }
                    _ => {}
                }
            }
            let swallow = SWALLOW_UP.load(Ordering::Relaxed);
            if (swallow == 1 && message == WM_LBUTTONUP) || (swallow == 2 && message == WM_RBUTTONUP) {
                SWALLOW_UP.store(0, Ordering::Relaxed);
                return LRESULT(1);
            }
        }
        // SAFETY: passes the event on unchanged.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    /// Starts listening for the click. Call it on the UI thread: the hook
    /// runs while that thread handles its messages.
    pub fn start() {
        STATE.store(WAITING, Ordering::Relaxed);
        ACTIVE.store(true, Ordering::Relaxed);
        let mut installed = HOOK.lock().unwrap_or_else(|poison| poison.into_inner());
        if installed.is_none() {
            // SAFETY: `hook` lives as long as the program; it is removed by `stop`.
            let handle = unsafe {
                let module = GetModuleHandleW(windows::core::PCWSTR::null()).ok();
                SetWindowsHookExW(WH_MOUSE_LL, Some(hook), module.map(Into::into), 0)
            };
            // Without the hook the click is still read by polling (see `poll`).
            if let Ok(handle) = handle {
                *installed = Some(handle.0 as isize);
            }
        }
    }

    /// The outcome so far. Without the hook (refused by Windows) a left
    /// click is still seen here, but it also reaches the window under it.
    pub fn poll() -> Outcome {
        if HOOK.lock().unwrap_or_else(|poison| poison.into_inner()).is_none() && ACTIVE.load(Ordering::Relaxed) && super::left_button_down() {
            if let Some((x, y)) = super::cursor_position() {
                X.store(x, Ordering::Relaxed);
                Y.store(y, Ordering::Relaxed);
                STATE.store(PICKED, Ordering::Relaxed);
                ACTIVE.store(false, Ordering::Relaxed);
            }
        }
        match STATE.load(Ordering::Relaxed) {
            PICKED => Outcome::Picked(X.load(Ordering::Relaxed), Y.load(Ordering::Relaxed)),
            CANCELLED => Outcome::Cancelled,
            _ => Outcome::Waiting,
        }
    }

    /// Stops listening. Returns `false` while the hook must stay to swallow
    /// the release of the click that ended the pick: call it again later.
    pub fn stop(force: bool) -> bool {
        ACTIVE.store(false, Ordering::Relaxed);
        STATE.store(WAITING, Ordering::Relaxed);
        if !force && SWALLOW_UP.load(Ordering::Relaxed) != 0 && super::any_button_down() {
            return false;
        }
        SWALLOW_UP.store(0, Ordering::Relaxed);
        if let Some(handle) = HOOK.lock().unwrap_or_else(|poison| poison.into_inner()).take() {
            // SAFETY: a hook installed by `start`.
            let _ = unsafe { UnhookWindowsHookEx(HHOOK(handle as *mut _)) };
        }
        true
    }
}

/// The left or the right mouse button is pressed now.
pub fn any_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_RBUTTON;
    // SAFETY: no preconditions.
    left_button_down() || unsafe { GetAsyncKeyState(i32::from(VK_RBUTTON.0)) as u16 & 0x8000 != 0 }
}

/// The Escape key is pressed now (even when another window has the focus).
pub fn escape_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
    // SAFETY: no preconditions.
    unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE.0)) as u16 & 0x8000 != 0 }
}

/// Local date and time for file names (`20261202-231500`).
pub fn local_timestamp() -> String {
    // SAFETY: GetLocalTime fills the structure and does not fail.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Local date and time in a name that sorts by date (`2026-12-02_23-15-00`).
pub fn local_time_for_file_name() -> String {
    // SAFETY: GetLocalTime fills the structure and does not fail.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02}_{:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Local date and time for a line of text (`2026-12-02 23:15:00.250`).
pub fn local_time_text() -> String {
    // SAFETY: GetLocalTime fills the structure and does not fail.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// How far the local time is ahead of UTC, in minutes.
pub fn local_offset_minutes() -> i64 {
    use windows::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let minutes = |t: windows::Win32::Foundation::SYSTEMTIME| {
        crate::log::days_from_civil(t.wYear.into(), t.wMonth.into(), t.wDay.into()) * 1440 + i64::from(t.wHour) * 60 + i64::from(t.wMinute)
    };
    // SAFETY: both fill the structure and do not fail.
    let (utc, local) = unsafe { (GetSystemTime(), GetLocalTime()) };
    // Time zones move by quarters of an hour: a minute may pass between the calls.
    ((minutes(local) - minutes(utc)) as f64 / 15.).round() as i64 * 15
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::WPARAM;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, PostQuitMessage, PostThreadMessageW, WM_APP};

    /// A loop of messages whose work always leaves another message, as that of GPUI when it has
    /// more to do than fits in its turn: after how many it ends, out of 1000.
    fn messages_before_the_end() -> Option<usize> {
        let mut message = MSG::default();
        // SAFETY: messages of the thread of this test, which has no windows; there is always one.
        (0..1000).find(|_| unsafe {
            let _ = PostThreadMessageW(GetCurrentThreadId(), WM_APP, WPARAM(0), LPARAM(0));
            !GetMessageW(&mut message, None, 0, 0).as_bool()
        })
    }

    #[test]
    fn closing_does_not_wait_for_an_editor_with_nothing_to_do() {
        // SAFETY: it only says to this thread that it has to end.
        unsafe { PostQuitMessage(0) };
        assert_eq!(messages_before_the_end(), None, "what `App::quit` does waits for ever: if not, it is enough");
        assert!(post_quit());
        assert!(messages_before_the_end().is_some());
    }
}
