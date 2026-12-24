//! The Output Log on disk: one file per editor session in the project's
//! `.oxide/logs/`, with the lines of the editor, of the game and of the
//! packaging.
//!
//! Every line is written as it arrives, so the file is complete up to the last
//! one even when the editor crashes; a panic is written there too. When a
//! project opens, the logs of the last sessions are kept (Editor Preferences,
//! [`MIN_KEPT`] to [`MAX_KEPT`]) and the older ones deleted. The folder is not
//! a cache: whatever clears `.oxide/` for a clean import must leave it alone.

use crate::log::{Level, LogEntry, Source};
use std::fs::File;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// How many previous sessions are kept, besides the current one.
pub const MIN_KEPT: u32 = 3;
pub const MAX_KEPT: u32 = 10;

const PREFIX: &str = "Editor-";
const EXTENSION: &str = "log";

/// The file of this session: one for the whole editor, because the lines
/// arrive from several logs and a panic from any thread.
static CURRENT: Mutex<Option<LogFile>> = Mutex::new(None);

/// The largest file of one session: a line written at every frame must not fill the disk.
const MAX_BYTES: u64 = 100 * 1024 * 1024;

struct LogFile {
    path: PathBuf,
    file: File,
    written: u64,
    /// [`MAX_BYTES`], less in the tests.
    limit: u64,
}

fn current_file() -> MutexGuard<'static, Option<LogFile>> {
    CURRENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl LogFile {
    /// Starts a file in `dir` and deletes the logs older than the last `kept`
    /// sessions.
    fn start(dir: &Path, name: &str, kept: u32) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;
        std::fs::create_dir_all(dir)?;
        let mut attempt = 1;
        let (path, file) = loop {
            // Two editors started in the same second: `_` sorts after the dot.
            let suffix = if attempt == 1 { String::new() } else { format!("_{attempt}") };
            let path = dir.join(format!("{name}{suffix}.{EXTENSION}"));
            // Others can read it while it grows, not delete it: another editor
            // on the same project leaves it alone when it cleans up.
            match std::fs::OpenOptions::new().write(true).create_new(true).share_mode(FILE_SHARE_READ).open(&path) {
                Ok(file) => break (path, file),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => attempt += 1,
                Err(err) => return Err(err),
            }
        };
        prune(dir, kept, Some(&path));
        Ok(Self { path, file, written: 0, limit: MAX_BYTES })
    }

    /// Writes until the limit; the line that would go over it is replaced by one
    /// that says so, and is the last.
    fn append(&mut self, text: &str) -> io::Result<()> {
        if self.written >= self.limit {
            return Ok(());
        }
        self.written += text.len() as u64;
        if self.written < self.limit {
            return self.file.write_all(text.as_bytes());
        }
        let end = format!(
            "{} WARN  [Editor] This file reached {} MB: nothing else of this session is written here. The Output Log goes on.\n",
            crate::win32::local_time_text(),
            self.limit / (1024 * 1024)
        );
        self.file.write_all(end.as_bytes())
    }
}

/// The session writes in `dir` from now on. `first` are the lines the log
/// already has: they are written only in the first file of the session, those
/// of another project stay in its own.
pub fn open<'a>(dir: &Path, header: &str, kept: u32, first: impl Iterator<Item = &'a LogEntry>) -> io::Result<()> {
    let mut current = current_file();
    if current.as_ref().is_some_and(|log| log.path.parent() == Some(dir)) {
        return Ok(());
    }
    let mut log = LogFile::start(dir, &format!("{PREFIX}{}", crate::win32::local_time_for_file_name()), kept)?;
    log.append(&format!("{header}\n"))?;
    if current.is_none() {
        for entry in first {
            log.append(&line("Editor", entry))?;
        }
    }
    *current = Some(log);
    Ok(())
}

/// One write per line: nothing stays in the memory of the editor. An error
/// (the disk is full) stops the file for this session, and is returned once.
pub fn write(source: &str, entry: &LogEntry) -> io::Result<()> {
    let mut current = current_file();
    let Some(log) = current.as_mut() else { return Ok(()) };
    let written = log.append(&line(source, entry));
    if written.is_err() {
        *current = None;
    }
    written
}

/// The file of this session.
pub fn current() -> Option<PathBuf> {
    current_file().as_ref().map(|log| log.path.clone())
}

fn line(source: &str, entry: &LogEntry) -> String {
    let time = &entry.time;
    let level = match entry.level {
        Level::Trace => "TRACE",
        Level::Debug => "DEBUG",
        Level::Info => "INFO",
        Level::Warn => "WARN",
        Level::Error => "ERROR",
    };
    match entry.source {
        Source::Divider => format!("{time} ======== {} ========\n", entry.text),
        Source::Editor => format!("{time} {level:<5} [{source}] {}\n", entry.text),
        // The game writes the level too.
        Source::Game => format!("{time} {level:<5} [Game] {}\n", crate::log::without_level(&entry.text).unwrap_or(&entry.text)),
    }
}

/// The log files of `dir`, the most recent first.
pub fn list(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        // Only ours: anything else in the folder is never touched.
        .filter(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            name.starts_with(PREFIX) && path.extension().is_some_and(|extension| extension == EXTENSION)
        })
        .collect();
    // The name begins with the date.
    files.sort();
    files.reverse();
    files
}

/// Deletes the logs older than the last `kept` sessions; `current` does not
/// count. One in use by another editor stays.
pub fn prune(dir: &Path, kept: u32, current: Option<&Path>) {
    for old in list(dir).into_iter().filter(|path| Some(path.as_path()) != current).skip(kept as usize) {
        let _ = std::fs::remove_file(old);
    }
}

/// The logs folder of the open project.
pub fn folder(cx: &gpui::App) -> Option<PathBuf> {
    crate::project::ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.project.logs_dir())
}

/// `log.files`: absolute paths, so that another program can read them.
pub fn to_json(cx: &gpui::App) -> serde_json::Value {
    let current = current();
    let folder = folder(cx);
    let files: Vec<_> = folder
        .iter()
        .flat_map(|folder| list(folder))
        .map(|path| {
            let metadata = std::fs::metadata(&path).ok();
            let modified = metadata.as_ref().and_then(|data| data.modified().ok()).and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
            serde_json::json!({
                "path": path,
                "current": Some(&path) == current.as_ref(),
                "size": metadata.map(|data| data.len()),
                "modified": modified.map(|time| time.as_secs()),
            })
        })
        .collect();
    serde_json::json!({ "folder": folder, "current": current, "files": files })
}

/// Help › Open Logs Folder, and the button in the Output Log.
pub fn open_folder(cx: &mut gpui::App) {
    match folder(cx) {
        Some(folder) => {
            // Explorer itself, not `open_with_system`: that one can report
            // success without showing a window (an editor started by a packaged app).
            use std::os::windows::process::CommandExt as _;
            let opened = std::fs::create_dir_all(&folder)
                .and_then(|()| std::process::Command::new("explorer.exe").raw_arg(format!("\"{}\"", folder.display())).spawn());
            if let Err(error) = opened {
                crate::toasts::Toast::error(crate::i18n::trf("The logs folder cannot be opened: {error}", &[("error", &error.to_string())])).show(cx);
            }
        }
        None => {
            crate::toasts::Toast::info(crate::i18n::tr("The logs are saved with a project: open one first")).show(cx);
        }
    }
}

/// A panic of the editor ends in the log file too: an installed editor has no
/// console to print it on.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // `try_lock`: a panic while a line is being written must not hang.
        if let Ok(mut current) = CURRENT.try_lock()
            && let Some(log) = current.as_mut()
        {
            let thread = std::thread::current();
            let text = format!(
                "{} ERROR [Editor] panic in thread {:?}: {info}\n{}\n",
                crate::win32::local_time_text(),
                thread.name().unwrap_or("unnamed"),
                std::backtrace::Backtrace::force_capture()
            );
            let _ = log.file.write_all(text.as_bytes());
        }
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxide-log-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        list(dir).iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    fn entry(level: Level, source: Source, text: &str) -> LogEntry {
        LogEntry { level, source, time: "2026-12-21 02:30:00.125".into(), text: text.into() }
    }

    #[test]
    fn the_last_sessions_are_kept() {
        let dir = scratch("kept");
        for day in 1..=6 {
            drop(LogFile::start(&dir, &format!("Editor-2026-12-0{day}_10-00-00"), 3).unwrap());
        }
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        // The current one and the three before it.
        assert_eq!(names(&dir), [6, 5, 4, 3].map(|day| format!("Editor-2026-12-0{day}_10-00-00.log")));
        prune(&dir, 1, Some(&dir.join("Editor-2026-12-06_10-00-00.log")));
        assert_eq!(names(&dir), ["Editor-2026-12-06_10-00-00.log", "Editor-2026-12-05_10-00-00.log"]);
        assert!(dir.join("notes.txt").is_file());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_line_at_every_frame_does_not_fill_the_disk() {
        let dir = scratch("limit");
        let mut log = LogFile::start(&dir, "Editor-2026-12-01_10-00-00", 3).unwrap();
        log.limit = 1000;
        for frame in 0..1000 {
            log.append(&format!("the same line {frame}\n")).unwrap();
        }
        let text = std::fs::read_to_string(&log.path).unwrap();
        assert!(text.len() < 1200, "{}", text.len());
        assert!(text.starts_with("the same line 0\nthe same line 1\n"));
        assert!(text.lines().last().unwrap().contains("nothing else of this session"));
        assert_eq!(text.matches("nothing else of this session").count(), 1);
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_log_in_use_is_not_deleted_and_two_in_a_second_differ() {
        let dir = scratch("in-use");
        let first = LogFile::start(&dir, "Editor-2026-12-01_10-00-00", 3).unwrap();
        let second = LogFile::start(&dir, "Editor-2026-12-01_10-00-00", 0).unwrap();
        assert!(first.path.is_file(), "the other editor is still writing it");
        assert_eq!(names(&dir), ["Editor-2026-12-01_10-00-00_2.log", "Editor-2026-12-01_10-00-00.log"]);
        drop((first, second));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The only test that uses the file of the session.
    #[test]
    fn lines_are_on_disk_as_they_arrive() {
        let (one, two) = (scratch("one"), scratch("two"));
        let early = entry(Level::Info, Source::Editor, "before the project");
        open(&one, "header", 3, [&early].into_iter()).unwrap();
        let path = current().unwrap();
        write("Editor", &entry(Level::Error, Source::Game, "boom")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("header\n"), "{text}");
        assert!(text.contains("INFO  [Editor] before the project\n") && text.ends_with("ERROR [Game] boom\n"), "{text}");
        // The same project opened again goes on in the same file.
        open(&one, "header", 3, [&early].into_iter()).unwrap();
        assert_eq!(current().unwrap(), path);
        // Another project has its own, without the lines of the first.
        open(&two, "other", 3, [&early].into_iter()).unwrap();
        assert_eq!(std::fs::read_to_string(current().unwrap()).unwrap(), "other\n");
        *current_file() = None;
        std::fs::remove_dir_all(&one).unwrap();
        std::fs::remove_dir_all(&two).unwrap();
    }

    #[test]
    fn lines_say_time_level_and_source() {
        assert_eq!(line("Editor", &entry(Level::Info, Source::Editor, "Connected")), "2026-12-21 02:30:00.125 INFO  [Editor] Connected\n");
        assert_eq!(line("Package", &entry(Level::Warn, Source::Editor, "big")), "2026-12-21 02:30:00.125 WARN  [Package] big\n");
        assert_eq!(line("Editor", &entry(Level::Error, Source::Game, "ERROR bevy: boom")), "2026-12-21 02:30:00.125 ERROR [Game] bevy: boom\n");
        assert_eq!(line("Editor", &entry(Level::Info, Source::Divider, "My Game")), "2026-12-21 02:30:00.125 ======== My Game ========\n");
    }
}
