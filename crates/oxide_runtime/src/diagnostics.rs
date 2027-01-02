//! Field diagnostics: log to file and panic reports.
//!
//! A shipped game has no console (see `oxide_build::package`), so
//! nobody reads stderr. Here every Oxide game, besides stderr:
//!
//! - writes the log to `%LOCALAPPDATA%\<title>\logs\game.log`; the log
//!   of the previous start stays in `game.prev.log`;
//! - on every panic writes `crash-YYYYMMDD-hhmmss.txt` in the same folder,
//!   with message, location, thread and backtrace, and reports it with a
//!   dialog box (only when the game runs on its own, not in the editor);
//! - when the graphics card stops responding, does the same with a report of
//!   its own, and ends the game if it does not close by itself.
//!
//! `OXIDE_LOG_DIR` replaces the folder, useful in tests.
//! `OXIDE_DEBUG_PANIC=1` causes a panic at the first frame, to check the
//! report on an executable that is already packaged. `OXIDE_DEBUG_GPU_LOSS=1`
//! makes the graphics card stop, for the same reason (`oxide_render::card_loss`).

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use bevy::log::BoxedLayer;
use bevy::log::tracing_subscriber::Layer;
use bevy::prelude::*;
use oxide_platform::folders::local_data;
use oxide_platform::time::LocalTime;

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
        #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
        card::watch();
    }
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
    local_data().map_or_else(|| PathBuf::from("."), |base| base.join(sanitize(title)))
}

/// Log folder for this game, if it can be derived.
pub fn log_dir(title: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OXIDE_LOG_DIR") {
        return Some(PathBuf::from(dir));
    }
    if given_dir().is_none() {
        local_data()?;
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
            return create_log(&dir.join(format!("game-{}.log", oxide_platform::process_id())));
        }
    }
    create_log(&current)
}

/// To read as well ([`written`]).
fn create_log(path: &Path) -> io::Result<File> {
    File::options().read(true).write(true).create(true).truncate(true).open(path)
}

/// The log so far. From the open file, not from its path: a second copy of the game takes the
/// name for itself.
#[cfg_attr(not(feature = "render"), allow(dead_code))]
fn written(log: &Mutex<File>) -> io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = log.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    let read = file.read_to_end(&mut bytes);
    file.seek(SeekFrom::End(0))?;
    read.map(|_| String::from_utf8_lossy(&bytes).into_owned())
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
        // Without the graphics card many things fail: the player already knows why, and the
        // log has the rest.
        #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
        if card::was_lost() {
            // `try_lock`, as below.
            if let Some(mut file) = STATE.get().and_then(|state| state.log.try_lock().ok()) {
                let _ = writeln!(file, "PANIC after the graphics card was lost: {info}");
            }
            previous(info);
            return;
        }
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

    let mut out = report_head(title);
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

/// What every report begins with.
fn report_head(title: &str) -> String {
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    let mut out = String::new();
    let _ = writeln!(out, "=== Crash report of {title} ===");
    let _ = writeln!(out, "Local time:  {}", local_timestamp());
    let _ = writeln!(out, "Executable:  {exe}");
    let _ = writeln!(out, "Process:     {}", oxide_platform::process_id());
    out
}

/// The graphics card that stops responding. Bevy closes the game without a word, when it gets
/// there: a system that waits for the card keeps it from doing it, and the window stays still
/// for ever (#172).
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
mod card {
    use super::*;
    use bevy::render::error_handler::{ON_DEVICE_LOST, OnDeviceLost, device_was_lost};

    /// The lines of the log in the report: what the card was doing is among the last.
    const LINES: usize = 80;

    pub(super) fn watch() {
        let _ = ON_DEVICE_LOST.set(OnDeviceLost { tell, end });
    }

    /// Whether it happened. It comes back when the player has been told.
    pub(super) fn was_lost() -> bool {
        device_was_lost()
    }

    fn tell(description: &str) {
        let Some(state) = STATE.get() else { return };
        // Who found it out first may still be writing what the card was doing.
        std::thread::sleep(std::time::Duration::from_millis(500));
        let path = state.dir.join(format!("crash-{}.txt", local_timestamp()));
        let log = written(&state.log).unwrap_or_default();
        let saved = std::fs::write(&path, report(&state.title, description, &log)).is_ok();
        if saved {
            error!("the graphics card was lost: report in {}", path.display());
        }
        if !state.hosted {
            show_error(&state.title, &message(&state.title, description, saved.then_some(&path)));
        }
    }

    pub(super) fn message(title: &str, description: &str, report: Option<&PathBuf>) -> String {
        let report = match report {
            Some(path) => format!("The report was saved to:\n{}", path.display()),
            None => "The report could not be saved.".to_owned(),
        };
        // wgpu gives the device up also when there is no memory left (`Device::lose`).
        let (what, often) = if description.contains("memory") {
            ("There is no memory left on the graphics card", "close other programs, or lower the quality in the settings")
        } else {
            ("The graphics card stopped responding", "restart the PC and update the software of your graphics card")
        };
        format!("{what}, and {title} has to close.\n\nYou can start it again. If it happens often, {often}.\n\n{report}")
    }

    pub(super) fn report(title: &str, description: &str, log: &str) -> String {
        let mut out = report_head(title);
        let _ = writeln!(out, "Message:     the graphics card was lost: {description}");
        let lines: Vec<&str> = log.lines().collect();
        let _ = writeln!(out, "\nEnd of the log:");
        for line in &lines[lines.len().saturating_sub(LINES)..] {
            let _ = writeln!(out, "{line}");
        }
        out
    }

    /// The ordinary way out waits for the graphics driver, which may not answer any more.
    fn end() {
        #[cfg(windows)]
        {
            use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
            // SAFETY: the process is this one.
            let _ = unsafe { TerminateProcess(GetCurrentProcess(), 1) };
        }
        std::process::abort();
    }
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

fn local_timestamp() -> String {
    let t = LocalTime::now();
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second)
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
    fn the_log_is_read_while_it_is_written() {
        let dir = std::env::temp_dir().join(format!("oxide-log-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let log = Mutex::new(open_log(&dir).unwrap());
        writeln!(log.lock().unwrap(), "first").unwrap();
        // A second copy of the game, with the same folder.
        let second = open_log(&dir).unwrap();
        assert_eq!(written(&log).unwrap(), "first\n");
        writeln!(log.lock().unwrap(), "second").unwrap();
        assert_eq!(written(&log).unwrap(), "first\nsecond\n");
        drop((log, second));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(feature = "render")]
    #[test]
    fn a_lost_graphics_card_has_a_report_and_plain_words() {
        let log: String = (0..200).map(|n| format!("line {n}\n")).collect();
        let report = card::report("My Game", "device is lost", &log);
        assert!(report.starts_with("=== Crash report of My Game ==="));
        assert!(report.contains("device is lost") && report.ends_with("line 199\n"));
        assert!(!report.contains("line 100\n"));
        let saved = PathBuf::from("crash-1.txt");
        let text = card::message("My Game", "Device is lost", Some(&saved));
        assert!(text.contains("stopped responding, and My Game has to close") && text.ends_with("crash-1.txt"));
        for word in ["device", "GPU", "driver", "Vulkan", "error"] {
            assert!(!text.contains(word), "{word}");
        }
        let text = card::message("My Game", "Out of memory", None);
        assert!(text.starts_with("There is no memory left") && text.ends_with("could not be saved."));
    }

    #[test]
    fn timestamp_has_the_expected_format() {
        let t = local_timestamp();
        assert_eq!(t.len(), 15);
        assert_eq!(&t[8..9], "-");
    }
}
