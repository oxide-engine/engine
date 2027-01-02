//! Field diagnostics: log to file and panic reports.
//!
//! A shipped game has no console (see `oxide_build::package`), so
//! nobody reads stderr. Here every Oxide game, besides stderr:
//!
//! - writes the log to `%LOCALAPPDATA%\<title>\logs\game.log`; the log
//!   of the previous start stays in `game.prev.log`;
//! - on a panic writes `crash-YYYYMMDD-hhmmss.txt` in the same folder,
//!   with message, location, thread and backtrace, and reports it with a
//!   dialog box (only when the game runs on its own, not in the editor);
//! - does the same for an error of the rendering that closes the game
//!   (something wgpu does not accept, no memory left);
//! - when the graphics card stops responding, does the same with a report of
//!   its own, and ends the game if it does not close by itself.
//!
//! A game that goes down has one report. It fails in other places too, and what
//! matters is the first: the rest is added below it, without a word to the
//! player. What goes wrong long after is another thing, with a report of its own.
//!
//! `OXIDE_LOG_DIR` replaces the folder, useful in tests.
//! `OXIDE_DEBUG_PANIC=1` causes a panic at the first frame, to check the
//! report on an executable that is already packaged. `OXIDE_DEBUG_GPU_LOSS=1`
//! makes the graphics card stop, for the same reason, `OXIDE_DEBUG_RENDER_ERROR=1`
//! makes an error of the rendering and `OXIDE_DEBUG_PANIC=render` a panic while a
//! frame is drawn (`oxide_render::card_loss`).

use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::ThreadId;

use bevy::log::BoxedLayer;
use bevy::log::tracing_subscriber::Layer;
use bevy::prelude::*;
use oxide_platform::folders::local_data;
use oxide_platform::time::{Duration, Instant, LocalTime};

const LOG_FILE: &str = "game.log";
const PREV_LOG_FILE: &str = "game.prev.log";

/// Global state: `LogPlugin::custom_layer` is a function pointer, so
/// it cannot capture anything and the file must live in a static.
struct State {
    dir: PathBuf,
    log: Mutex<File>,
    title: String,
    hosted: bool,
    report: Mutex<Report>,
    player: Player,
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
    let state = State { dir, log: Mutex::new(log), title: title.to_owned(), hosted, report: Mutex::default(), player: Player::default() };
    if STATE.set(state).is_ok() {
        install_panic_hook();
        #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
        rendering::watch();
    }
}

/// A panic with the lock held leaves everything as it was.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The last report of this run.
#[derive(Default)]
struct Report {
    path: Option<PathBuf>,
    begun: Option<Instant>,
    added: usize,
}

/// What is added to a report, at most: something may fail at every frame.
const ADDED: usize = 20;

impl Report {
    /// Writes `text` below the last report if it comes from the same thing, or else in a new one:
    /// not every panic closes the game, and the one that does may come an hour later.
    ///
    /// `known`: the player would not be told ([`Player::knows`]). So a message never names a report
    /// that was already full.
    fn add(&mut self, dir: &Path, text: &str, known: bool) -> io::Result<PathBuf> {
        if let Some(path) = self.path.as_ref().filter(|_| known || is_recent(self.begun)) {
            if self.added < ADDED {
                self.added += 1;
                write!(File::options().append(true).open(path)?, "\n\n=== Then, in the same run ===\n{text}")?;
            }
            return Ok(path.clone());
        }
        let (mut file, path) = new_report(dir)?;
        *self = Self { path: Some(path.clone()), begun: Some(Instant::now()), added: 0 };
        file.write_all(text.as_bytes())?;
        Ok(path)
    }
}

/// A file that was not there: two copies of a game can fail in the same second.
fn new_report(dir: &Path) -> io::Result<(File, PathBuf)> {
    let now = local_timestamp();
    let mut name = format!("crash-{now}.txt");
    for other in 2.. {
        let path = dir.join(&name);
        match File::options().write(true).create_new(true).open(&path) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => name = format!("crash-{now}-{other}.txt"),
            file => return Ok((file?, path)),
        }
    }
    unreachable!("there is always another number")
}

/// What the player was told.
#[derive(Default)]
struct Player(Mutex<Told>);

#[derive(Default)]
struct Told {
    /// Who is telling, until the player has read.
    by: Option<ThreadId>,
    /// When they had read.
    at: Option<Instant>,
}

/// What goes wrong within this time of a message, or of a new report, comes from the same thing.
/// Later the game was still there, and the player has to know again.
const SAME: Duration = Duration::from_secs(30);

fn is_recent(at: Option<Instant>) -> bool {
    at.is_some_and(|at| at.elapsed() < SAME)
}

impl Player {
    /// Whether they are reading, or just did: [`tell`](Self::tell) would say nothing new.
    fn knows(&self) -> bool {
        let told = lock(&self.0);
        told.by.is_some() || is_recent(told.at)
    }

    /// Calls `show`, which comes back when the player has read; if they are reading of something
    /// else, or just did, only waits for that: a thread that went on could close the game under
    /// their eyes.
    fn tell(&self, show: impl FnOnce()) {
        let here = std::thread::current().id();
        loop {
            let mut told = lock(&self.0);
            match told.by {
                // It went wrong inside of the message.
                Some(by) if by == here => return,
                Some(_) => {
                    drop(told);
                    std::thread::sleep(Duration::from_millis(20));
                }
                None if is_recent(told.at) => return,
                None => {
                    told.by = Some(here);
                    break;
                }
            }
        }
        show();
        *lock(&self.0) = Told { by: None, at: Some(Instant::now()) };
    }
}

impl State {
    /// Writes what went wrong in a report.
    fn report(&self, text: &str) -> Option<PathBuf> {
        let known = self.player.knows();
        lock(&self.report).add(&self.dir, text, known).ok()
    }

    /// Writes what went wrong in a report and in the log.
    fn write(&self, what: &str, text: &str) -> Option<PathBuf> {
        let path = self.report(text);
        // Also in the log, so whoever reads only that sees it. try_lock: a panic may have
        // happened while the lock was already taken.
        if let Ok(mut file) = self.log.try_lock() {
            let report = path.as_ref().map_or_else(|| "no report".to_owned(), |path| format!("report in {}", path.display()));
            let _ = writeln!(file, "{what} — {report}\n{text}");
        }
        path
    }

    /// Tells it to the player, and comes back when they have read.
    fn tell(&self, text: &str, report: Option<&Path>) {
        if self.hosted {
            return;
        }
        let report = match report {
            Some(path) => format!("The report was saved to:\n{}", path.display()),
            None => "The report could not be saved.".to_owned(),
        };
        self.player.tell(|| show_error(&self.title, &format!("{text}\n\n{report}")));
    }
}

/// What the player reads when it is nothing they can do something about.
fn closed(title: &str) -> String {
    format!("{title} closed because of an error.")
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
    let mut file = lock(log);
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
        if let Some(state) = STATE.get() {
            let report = panic_report(&state.title, info, &std::backtrace::Backtrace::force_capture());
            // Without the graphics card many things fail. The player already knows why, and had
            // read it when this comes back; the report has the rest.
            #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
            let known = rendering::card_was_lost();
            #[cfg(not(all(feature = "render", not(target_arch = "wasm32"))))]
            let known = false;
            // An error of the rendering breaks what comes after it: it is the first to tell.
            #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
            rendering::write_found(state);
            let path = state.write("PANIC", &report);
            if !known {
                state.tell(&closed(&state.title), path.as_deref());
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
    write_stack(&mut out, backtrace);
    out
}

/// Where in the program: the last part of a report.
fn write_stack(out: &mut String, backtrace: &std::backtrace::Backtrace) {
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

/// What goes wrong with the rendering. Bevy closes the game without a word; when the graphics
/// card is lost only if it gets there: a system that waits for the card keeps it from doing it,
/// and the window stays still for ever (#172).
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
mod rendering {
    use super::*;
    use bevy::render::error_handler::{
        ErrorType, ON_DEVICE_LOST, ON_RENDER_ERROR, OnDeviceLost, OnRenderError, RenderError, device_was_lost,
    };

    /// The lines of the log in the report: what the card was doing is among the last.
    const LINES: usize = 80;

    /// The first error that was found, with where it comes from. Only the first: of those after
    /// it the log says enough.
    #[derive(Default)]
    pub(super) struct Found {
        seen: bool,
        text: Option<String>,
    }

    static FOUND: Mutex<Found> = Mutex::new(Found { seen: false, text: None });

    impl Found {
        pub(super) fn is_first(&mut self) -> bool {
            !std::mem::replace(&mut self.seen, true)
        }
    }

    pub(super) fn watch() {
        let _ = ON_DEVICE_LOST.set(OnDeviceLost { tell: lost, end });
        let _ = ON_RENDER_ERROR.set(OnRenderError { found, closes });
    }

    /// Whether the card was lost. It comes back when the player has been told.
    pub(super) fn card_was_lost() -> bool {
        device_was_lost()
    }

    /// On the thread that made the error, and the game may go on: nothing is written yet.
    fn found(description: &str) {
        if !lock(&FOUND).is_first() {
            return;
        }
        let Some(state) = STATE.get() else { return };
        let text = error_report(&state.title, description, &std::backtrace::Backtrace::force_capture());
        lock(&FOUND).text = Some(text);
    }

    /// Writes the error that was found in a report, if it is not in one yet.
    pub(super) fn write_found(state: &State) -> Option<PathBuf> {
        let text = lock(&FOUND).text.take()?;
        state.write("RENDERING ERROR", &text)
    }

    /// The game closes because of an error.
    fn closes(error: &RenderError) {
        let Some(state) = STATE.get() else { return };
        let path = write_found(state).or_else(|| {
            let mut text = report_head(&state.title);
            let _ = writeln!(text, "Message:     {:?} error of the rendering: {}", error.ty, error.description);
            state.write("RENDERING ERROR", &text)
        });
        let text = if error.ty == ErrorType::OutOfMemory { card_message(&state.title, true) } else { closed(&state.title) };
        state.tell(&text, path.as_deref());
    }

    fn lost(description: &str) {
        let Some(state) = STATE.get() else { return };
        // Who found it out first may still be writing what the card was doing.
        std::thread::sleep(Duration::from_millis(500));
        write_found(state);
        let log = written(&state.log).unwrap_or_default();
        let path = state.report(&loss_report(&state.title, description, &log));
        if let Some(path) = &path {
            error!("the graphics card was lost: report in {}", path.display());
        }
        // wgpu gives the device up also when there is no memory left (`Device::lose`).
        state.tell(&card_message(&state.title, description.contains("memory")), path.as_deref());
    }

    pub(super) fn card_message(title: &str, no_memory: bool) -> String {
        let (what, often) = if no_memory {
            ("There is no memory left on the graphics card", "close other programs, or lower the quality in the settings")
        } else {
            ("The graphics card stopped responding", "restart the PC and update the software of your graphics card")
        };
        format!("{what}, and {title} has to close.\n\nYou can start it again. If it happens often, {often}.")
    }

    pub(super) fn error_report(title: &str, description: &str, backtrace: &std::backtrace::Backtrace) -> String {
        let thread = std::thread::current();
        let mut out = report_head(title);
        let _ = writeln!(out, "Thread:      {}", thread.name().unwrap_or("(unnamed)"));
        let _ = writeln!(out, "Message:     error of the rendering: {}", description.trim_end());
        write_stack(&mut out, backtrace);
        out
    }

    pub(super) fn loss_report(title: &str, description: &str, log: &str) -> String {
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
        // `render`: in the rendering (`oxide_render::card_loss`).
        if std::env::var_os("OXIDE_DEBUG_PANIC").is_some_and(|value| value != "render") {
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

    /// A second panic while the game went down took the name of the first report.
    #[test]
    fn the_first_report_stays_and_what_follows_is_below_it() {
        let dir = std::env::temp_dir().join(format!("oxide-report-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Two copies of the game, in the same second.
        let (mut mine, mut other) = (Report::default(), Report::default());
        let paths = [&mut mine, &mut other].map(|report| report.add(&dir, "the cause", false).unwrap());
        assert_ne!(paths[0], paths[1]);
        for n in 0..ADDED + 5 {
            assert_eq!(mine.add(&dir, &format!("consequence {n}."), false).unwrap(), paths[0]);
        }
        let text = std::fs::read_to_string(&paths[0]).unwrap();
        assert!(text.starts_with("the cause\n") && text.contains("consequence 0."));
        assert!(text.contains(&format!("consequence {}.", ADDED - 1)) && !text.contains(&format!("consequence {ADDED}.")));
        assert_eq!(std::fs::read_to_string(&paths[1]).unwrap(), "the cause");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Work in the background that panics is lost and the game goes on. What closed it an hour later
    /// was in no report: the one of that work was full.
    #[test]
    fn what_goes_wrong_long_after_has_a_report_of_its_own() {
        let dir = std::env::temp_dir().join(format!("oxide-report-later-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut report = Report::default();
        let first = report.add(&dir, "a mesh", false).unwrap();
        for _ in 0..ADDED + 1 {
            report.add(&dir, "another mesh", false).unwrap();
        }
        let full = std::fs::read_to_string(&first).unwrap();

        report.begun = Instant::now().checked_sub(SAME);
        // The player took their time to read, and the game goes down only now.
        assert_eq!(report.add(&dir, "still the same", true).unwrap(), first);
        let second = report.add(&dir, "the crash", false).unwrap();
        assert_ne!(first, second);
        // The new one has all of its room.
        assert_eq!(report.add(&dir, "its consequence", false).unwrap(), second);
        let text = std::fs::read_to_string(&second).unwrap();
        assert!(text.starts_with("the crash\n") && text.contains("its consequence"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), full);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_player_is_told_once_and_the_others_wait_for_it() {
        use std::sync::mpsc::channel;
        let all = Player::default();
        let player = &all;
        let (shown, is_shown) = channel();
        let (read, is_read) = channel::<()>();
        let (after, is_after) = channel();
        assert!(!player.knows());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                player.tell(|| {
                    // A panic inside of the message does not wait for itself.
                    player.tell(|| panic!("a message inside of a message"));
                    shown.send(()).unwrap();
                    is_read.recv().unwrap();
                });
            });
            is_shown.recv().unwrap();
            assert!(player.knows(), "while they read");
            scope.spawn(move || {
                player.tell(|| panic!("two messages for the same thing"));
                after.send(()).unwrap();
            });
            assert!(is_after.recv_timeout(Duration::from_millis(200)).is_err(), "the player is reading");
            read.send(()).unwrap();
            is_after.recv_timeout(Duration::from_secs(60)).unwrap();
        });
        assert!(player.knows(), "just after");
        // Long after, it is another thing.
        lock(&player.0).at = Instant::now().checked_sub(SAME);
        assert!(!player.knows());
        let mut again = false;
        player.tell(|| again = true);
        assert!(again);
    }

    #[cfg(feature = "render")]
    #[test]
    fn a_rendering_error_has_the_report_of_a_panic() {
        let text = rendering::error_report("My Game", "Validation Error\n\n", &std::backtrace::Backtrace::force_capture());
        assert!(text.starts_with("=== Crash report of My Game ===") && text.contains("error of the rendering: Validation Error\n"));
        assert!(text.contains("Thread:      ") && text.contains("Stack (module+offset"));
        let mut found = rendering::Found::default();
        assert!(found.is_first() && !found.is_first());
        assert_eq!(closed("My Game"), "My Game closed because of an error.");
    }

    #[cfg(feature = "render")]
    #[test]
    fn a_lost_graphics_card_has_a_report_and_plain_words() {
        let log: String = (0..200).map(|n| format!("line {n}\n")).collect();
        let report = rendering::loss_report("My Game", "device is lost", &log);
        assert!(report.starts_with("=== Crash report of My Game ==="));
        assert!(report.contains("device is lost") && report.ends_with("line 199\n"));
        assert!(!report.contains("line 100\n"));
        let text = rendering::card_message("My Game", false);
        assert!(text.contains("stopped responding, and My Game has to close"));
        for word in ["device", "GPU", "driver", "Vulkan", "error"] {
            assert!(!text.contains(word), "{word}");
        }
        assert!(rendering::card_message("My Game", true).starts_with("There is no memory left"));
    }

    #[test]
    fn timestamp_has_the_expected_format() {
        let t = local_timestamp();
        assert_eq!(t.len(), 15);
        assert_eq!(&t[8..9], "-");
    }
}
