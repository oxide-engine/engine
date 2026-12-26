//! Field diagnostics: log to file and panic reports.
//!
//! A shipped game has no console (see `oxide_build::package`), so
//! nobody reads stderr. Here every Oxide game, besides stderr:
//!
//! - writes the log to `%LOCALAPPDATA%\<title>\logs\game.log`; the log
//!   of the previous start stays in `game.prev.log`;
//! - on every panic writes `crash-YYYYMMDD-hhmmss.txt` in the same folder,
//!   with message, location, thread and backtrace, and reports it with a
//!   dialog box (only when the game runs on its own, not in the editor).
//!
//! `OXIDE_LOG_DIR` replaces the folder, useful in tests.
//! `OXIDE_DEBUG_PANIC=1` causes a panic at the first frame, to check the
//! report on an executable that is already packaged.

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use bevy::log::BoxedLayer;
use bevy::log::tracing_subscriber::Layer;
use bevy::prelude::*;

const LOG_FILE: &str = "game.log";
const PREV_LOG_FILE: &str = "game.prev.log";

/// Global state: `LogPlugin::custom_layer` is a function pointer, so
/// it cannot capture anything and the file must live in a static.
struct State {
    dir: PathBuf,
    log: Mutex<File>,
    title: String,
    hosted: bool,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Prepares folder, log file and panic hooks. It must be called before
/// `LogPlugin` builds the subscriber. Later calls do
/// nothing. An error (folder not writable) does not block the game: only
/// stderr remains.
pub(crate) fn init(title: &str, hosted: bool) {
    if STATE.get().is_some() {
        return;
    }
    let Some(dir) = log_dir(title) else { return };
    let Ok(log) = open_log(&dir) else { return };
    let state = State { dir, log: Mutex::new(log), title: title.to_owned(), hosted };
    if STATE.set(state).is_ok() {
        install_panic_hook();
    }
}

/// Where the data of who uses this machine are kept.
fn data_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    }
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))
}

/// The folder that whoever starts the program chose for its data (`--data`, `OXIDE_DATA_DIR`).
fn given_dir() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip_while(|arg| arg != "--data").skip(1);
    args.next().or_else(|| std::env::var_os("OXIDE_DATA_DIR")).map(PathBuf::from)
}

/// Per-user data folder of the game: `%LOCALAPPDATA%\<title>`, on Linux
/// `~/.local/share/<title>` (`--data` and `OXIDE_DATA_DIR` say another one; without any of
/// them, the current folder).
pub fn user_data_dir(title: &str) -> PathBuf {
    if let Some(dir) = given_dir() {
        return dir;
    }
    data_dir().map_or_else(|| PathBuf::from("."), |base| base.join(sanitize(title)))
}

/// Log folder for this game, if it can be derived.
pub fn log_dir(title: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OXIDE_LOG_DIR") {
        return Some(PathBuf::from(dir));
    }
    if given_dir().is_none() {
        data_dir()?;
    }
    Some(user_data_dir(title).join("logs"))
}

/// The path of the current log, if file logging is active.
pub fn log_file_path() -> Option<PathBuf> {
    STATE.get().map(|state| state.dir.join(LOG_FILE))
}

/// Removes from the title the characters Windows does not accept in folder names.
fn sanitize(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    // Windows also rejects names that end with a dot or a space.
    let cleaned = cleaned.trim().trim_end_matches('.').to_owned();
    if cleaned.is_empty() { "OxideGame".to_owned() } else { cleaned }
}

fn open_log(dir: &Path) -> io::Result<File> {
    std::fs::create_dir_all(dir)?;
    let current = dir.join(LOG_FILE);
    if current.exists() {
        // If the file is open in another instance the rotation fails:
        // in that case write to a separate file instead of mixing the lines.
        let _ = std::fs::remove_file(dir.join(PREV_LOG_FILE));
        if std::fs::rename(&current, dir.join(PREV_LOG_FILE)).is_err() {
            return File::create(dir.join(format!("game-{}.log", std::process::id())));
        }
    }
    File::create(current)
}

/// The layer that `LogPlugin` adds to the subscriber. Bevy's filter applies
/// to it too, so the file receives the same events as stderr.
pub(crate) fn file_layer(_app: &mut App) -> Option<BoxedLayer> {
    STATE.get()?;
    let layer = bevy::log::tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_thread_names(true)
        .with_writer(|| LogWriter);
    Some(layer.boxed())
}

/// Writes to the shared file. The formatter produces a whole line per
/// call, so one lock per write is enough not to split the lines.
/// The file has no buffer: after a crash the log is complete.
struct LogWriter;

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match STATE.get() {
            Some(state) => match state.log.lock() {
                Ok(mut file) => file.write(buf),
                Err(_) => Ok(buf.len()),
            },
            None => Ok(buf.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(state) = STATE.get() {
            let report = panic_report(&state.title, info, &std::backtrace::Backtrace::force_capture());
            let path = state.dir.join(format!("crash-{}.txt", local_timestamp()));
            let written = std::fs::write(&path, &report).is_ok();
            // Also in the log, so whoever reads only that sees the crash. try_lock:
            // the panic may have happened while the lock was already taken.
            if let Ok(mut file) = state.log.try_lock() {
                let _ = writeln!(file, "PANIC — report in {}\n{report}", path.display());
            }
            if !state.hosted {
                let detail = if written {
                    format!("The report was saved to:\n{}", path.display())
                } else {
                    "The report could not be saved.".to_owned()
                };
                show_error(&state.title, &format!("{} closed because of an error.\n\n{detail}", state.title));
            }
        }
        previous(info);
    }));
}

/// The text of the report: meant to be attached to a bug report.
fn panic_report(
    title: &str,
    info: &std::panic::PanicHookInfo<'_>,
    backtrace: &std::backtrace::Backtrace,
) -> String {
    let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "(non-text payload)".to_owned()
    };
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "unknown".to_owned());
    let thread = std::thread::current();
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();

    let mut out = String::new();
    let _ = writeln!(out, "=== Crash report of {title} ===");
    let _ = writeln!(out, "Local time:  {}", local_timestamp());
    let _ = writeln!(out, "Executable:  {exe}");
    let _ = writeln!(out, "Process:     {}", std::process::id());
    let _ = writeln!(out, "Thread:      {}", thread.name().unwrap_or("(unnamed)"));
    let _ = writeln!(out, "Location:    {location}");
    let _ = writeln!(out, "Message:     {message}");
    let _ = writeln!(out);
    // The .pdb is not shipped, so in the field std does not resolve names.
    // Module and offset are enough to resolve them later, with the .pdb
    // kept at packaging (WinDbg: `ln OxideSandbox+0x1234`).
    let _ = writeln!(out, "Stack (module+offset, resolve it with the .pdb of the same build):");
    for (i, frame) in raw_frames().iter().enumerate() {
        let _ = writeln!(out, "  {i:>2}: {frame}");
    }
    let text = backtrace.to_string();
    if text.lines().any(|l| l.contains("::")) {
        let _ = writeln!(out, "\nSymbolic backtrace:\n{text}");
    }
    out
}

/// The symbols are in the program itself: the backtrace above says it all.
#[cfg(not(windows))]
fn raw_frames() -> Vec<String> {
    Vec::new()
}

/// Return addresses of the current stack, as `module+0xoffset`.
#[cfg(windows)]
fn raw_frames() -> Vec<String> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    use windows::core::PCWSTR;

    let mut ips = [std::ptr::null_mut(); 62];
    // SAFETY: the buffer is valid and its length is the one passed.
    let count = unsafe { RtlCaptureStackBackTrace(0, &mut ips, None) } as usize;
    ips[..count]
        .iter()
        .map(|&ip| {
            let mut module = HMODULE::default();
            // SAFETY: with FROM_ADDRESS the "name" is any address of the
            // module; UNCHANGED_REFCOUNT avoids having to call FreeLibrary.
            let found = unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    PCWSTR(ip as *const u16),
                    &mut module,
                )
            };
            if found.is_err() {
                return format!("{ip:p}");
            }
            let mut buf = [0u16; 260];
            // SAFETY: valid module just obtained, buffer of the length passed.
            let len = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
            let path = String::from_utf16_lossy(&buf[..len]);
            let name = path.rsplit('\\').next().unwrap_or(&path).to_owned();
            format!("{name}+{:#x}", ip as usize - module.0 as usize)
        })
        .collect()
}

/// In UTC: the clock of a server.
#[cfg(not(windows))]
fn local_timestamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_secs());
    let (days, time) = (secs / 86_400, secs % 86_400);
    // Days from the civil calendar (Howard Hinnant's algorithm), counted from 1 March 0000.
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{:02}{:02}{:02}", time / 3600, time / 60 % 60, time % 60)
}

#[cfg(windows)]
fn local_timestamp() -> String {
    // SAFETY: GetLocalTime has no preconditions.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

#[cfg(not(windows))]
fn show_error(title: &str, text: &str) {
    eprintln!("{title}: {text}");
}

#[cfg(windows)]
fn show_error(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW};
    use windows::core::HSTRING;
    // SAFETY: strings valid for the whole call, no parent window.
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | MB_ICONERROR | MB_SETFOREGROUND);
    }
}

/// Adds the test panic when `OXIDE_DEBUG_PANIC` is set.
pub(crate) struct DebugPanicPlugin;

impl Plugin for DebugPanicPlugin {
    fn build(&self, app: &mut App) {
        if std::env::var_os("OXIDE_DEBUG_PANIC").is_some() {
            app.add_systems(Update, |mut frames: Local<u32>| {
                *frames += 1;
                if *frames == 3 {
                    panic!("test panic requested by OXIDE_DEBUG_PANIC");
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_removes_forbidden_characters() {
        assert_eq!(sanitize("Oxide Sandbox"), "Oxide Sandbox");
        assert_eq!(sanitize("A/B:C?"), "A_B_C_");
        assert_eq!(sanitize("  fine. "), "fine");
        assert_eq!(sanitize("..."), "OxideGame");
    }

    #[test]
    fn log_rotation() {
        let dir = std::env::temp_dir().join(format!("oxide-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        drop(open_log(&dir).unwrap());
        std::fs::write(dir.join(LOG_FILE), "first").unwrap();
        drop(open_log(&dir).unwrap());
        assert_eq!(std::fs::read_to_string(dir.join(PREV_LOG_FILE)).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(dir.join(LOG_FILE)).unwrap(), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn timestamp_has_the_expected_format() {
        let t = local_timestamp();
        assert_eq!(t.len(), 15);
        assert_eq!(&t[8..9], "-");
    }
}
