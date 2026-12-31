//! An add-on that runs: its process, its pipes, its lines.
//!
//! Nothing here waits for the other side. What goes to the add-on is written by a thread of
//! its own, because a program that does not read fills its pipe and would stop whoever writes;
//! what it says comes with a function called from the threads that read.
//!
//! The process and all those it starts are in a job object: they end with the [`Program`],
//! and with the editor even if it crashes.

use crate::store::Addon;
use anyhow::{Context as _, Result};
use oxide_devloop::process::KillOnCloseJob;
use oxide_protocol::addon::{MAX_LINE, Message, methods};
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant, SystemTime};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// In the name of the copy that runs of a linked program.
const STAGED: &str = ".oxide-run-";

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Message(Message),
    /// A line of its error output.
    Log(String),
    /// A line of its output that is not a message.
    Wrong(String),
    /// The process is over. Nothing comes after.
    Ended(Option<i32>),
}

pub struct Program {
    lines: Sender<String>,
    pid: u32,
    over: Arc<AtomicBool>,
    /// Closing it ends the process and those it started.
    _job: KillOnCloseJob,
}

impl Program {
    pub fn start(addon: &Addon, on_event: impl Fn(Event) + Send + Sync + Clone + 'static) -> Result<Self> {
        let manifest = addon.manifest.as_ref().map_err(|error| anyhow::anyhow!("{error}"))?;
        let program = addon.folder.join(&manifest.program);
        let program = if addon.is_linked() { stage(&program)? } else { program };
        let mut command = Command::new(&program);
        command
            .args(&manifest.args)
            .current_dir(&addon.folder)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        Self::spawn(command, on_event).with_context(|| format!("cannot start {}", program.display()))
    }

    fn spawn(mut command: Command, on_event: impl Fn(Event) + Send + Sync + Clone + 'static) -> Result<Self> {
        let job = KillOnCloseJob::new().context("creating the job object")?;
        let mut child = command.spawn()?;
        if let Err(error) = job.assign(&child) {
            let _ = child.kill();
            return Err(error).context("assigning the program to the job object");
        }
        let pid = child.id();
        let mut stdin = child.stdin.take().context("no input")?;
        let stdout = child.stdout.take().context("no output")?;
        let stderr = child.stderr.take().context("no error output")?;

        let (lines, to_write) = channel::<String>();
        // It ends when the program closes its input, or when the `Program` goes away.
        std::thread::spawn(move || {
            for line in to_write {
                if stdin.write_all(line.as_bytes()).and_then(|()| stdin.flush()).is_err() {
                    return;
                }
            }
        });
        let events = on_event.clone();
        let reader = std::thread::spawn(move || read_messages(stdout, &events));
        let events = on_event.clone();
        let logger = std::thread::spawn(move || {
            read_lines(stderr, MAX_LINE, &mut |line| {
                if let Ok(line) = line {
                    events(Event::Log(line));
                }
            });
        });
        let over = Arc::new(AtomicBool::new(false));
        let ended = over.clone();
        std::thread::spawn(move || {
            let code = end_of(child);
            // Its last words come before the news of its end. A program it started may hold
            // the pipes: it is not waited for.
            let until = Instant::now() + Duration::from_millis(500);
            while !(reader.is_finished() && logger.is_finished()) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            ended.store(true, Ordering::Release);
            on_event(Event::Ended(code));
        });
        Ok(Self { lines, pid, over, _job: job })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The process has ended by itself.
    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::Acquire)
    }

    /// Asks it to end, gives it `patience`, then ends it. It waits: not for the thread of an
    /// interface.
    pub fn close(self, patience: Duration) {
        self.send(&Message::news(methods::SHUTDOWN, serde_json::Value::Null));
        let until = Instant::now() + patience;
        while !self.is_over() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// `false` if it is over.
    pub fn send(&self, message: &Message) -> bool {
        self.lines.send(message.line()).is_ok()
    }
}

fn end_of(mut child: Child) -> Option<i32> {
    child.wait().ok().and_then(|status| status.code())
}

fn read_messages(stdout: impl Read, on_event: &dyn Fn(Event)) {
    read_lines(stdout, MAX_LINE, &mut |line| match line {
        Ok(line) if line.trim().is_empty() => {}
        Ok(line) => match serde_json::from_str::<Message>(&line) {
            Ok(message) => on_event(Event::Message(message)),
            Err(error) => {
                let start: String = line.chars().take(200).collect();
                on_event(Event::Wrong(format!("its output is not a message ({error}): {start}")));
            }
        },
        Err(size) => on_event(Event::Wrong(format!("a line of {size} bytes is too long: large data goes in files"))),
    });
}

/// The lines of a stream, whole also when they come in pieces. One longer than `limit` is
/// skipped, and only its length is told.
fn read_lines(stream: impl Read, limit: usize, on_line: &mut dyn FnMut(Result<String, usize>)) {
    let mut stream = BufReader::with_capacity(64 * 1024, stream);
    let (mut line, mut size) = (Vec::new(), 0);
    let mut tell = |line: &mut Vec<u8>, size: &mut usize| {
        if *size > limit {
            on_line(Err(*size));
        } else {
            on_line(Ok(String::from_utf8_lossy(line).trim_end_matches('\r').to_owned()));
        }
        line.clear();
        *size = 0;
    };
    loop {
        let piece = match stream.fill_buf() {
            Ok([]) | Err(_) => break,
            Ok(piece) => piece,
        };
        let end = piece.iter().position(|byte| *byte == b'\n');
        let part = &piece[..end.unwrap_or(piece.len())];
        size += part.len();
        if size <= limit {
            line.extend_from_slice(part);
        }
        let used = part.len() + usize::from(end.is_some());
        stream.consume(used);
        if end.is_some() {
            tell(&mut line, &mut size);
        }
    }
    if size > 0 {
        tell(&mut line, &mut size);
    }
}

/// A copy of a linked program, next to it so that it finds its libraries: who writes the
/// add-on can build it again while it runs.
fn stage(program: &Path) -> Result<PathBuf> {
    let folder = program.parent().context("the program has no folder")?;
    let stem = program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    for old in std::fs::read_dir(folder).with_context(|| format!("cannot open the folder {}", folder.display()))?.flatten() {
        let name = old.file_name().to_string_lossy().into_owned();
        if name.starts_with(&format!("{stem}{STAGED}")) {
            // The one that still runs cannot be removed, and stays.
            let _ = std::fs::remove_file(old.path());
        }
    }
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
    let extension = program.extension().map(|extension| format!(".{}", extension.to_string_lossy())).unwrap_or_default();
    let staged = folder.join(format!("{stem}{STAGED}{now}{extension}"));
    std::fs::copy(program, &staged).with_context(|| format!("cannot start {}", program.display()))?;
    Ok(staged)
}

pub fn is_staged(name: &str) -> bool {
    name.contains(STAGED)
}

/// When the program of an add-on was built.
pub fn built(addon: &Addon) -> Option<SystemTime> {
    let manifest = addon.manifest.as_ref().ok()?;
    std::fs::metadata(addon.folder.join(&manifest.program)).and_then(|file| file.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc::Receiver;

    fn lines_of(text: &[u8], limit: usize) -> Vec<Result<String, usize>> {
        /// Gives a few bytes at a time, as a pipe may do.
        struct Pieces<'a>(&'a [u8]);
        impl Read for Pieces<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                let size = self.0.len().min(3).min(buffer.len());
                buffer[..size].copy_from_slice(&self.0[..size]);
                self.0 = &self.0[size..];
                Ok(size)
            }
        }
        let mut lines = Vec::new();
        read_lines(Pieces(text), limit, &mut |line| lines.push(line));
        lines
    }

    #[test]
    fn lines_are_whole_also_in_pieces() {
        assert_eq!(lines_of("una riga\r\nperò\n\nultima".as_bytes(), 100), [Ok("una riga".into()), Ok("però".into()), Ok(String::new()), Ok("ultima".into())]);
        assert_eq!(lines_of(b"0123456789\nshort\n", 6), [Err(10), Ok("short".into())]);
    }

    /// PowerShell as an add-on: the pipes are the real ones.
    fn script(text: &str) -> (Program, Receiver<Event>) {
        let mut command = Command::new("powershell.exe");
        command.args(["-NoProfile", "-NonInteractive", "-Command", text]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
        let (sender, receiver) = channel();
        let program = Program::spawn(command, move |event| {
            let _ = sender.send(event);
        });
        (program.unwrap(), receiver)
    }

    fn next(events: &Receiver<Event>) -> Event {
        events.recv_timeout(Duration::from_secs(30)).expect("the program says something")
    }

    #[test]
    fn a_program_answers_speaks_nonsense_and_ends() {
        let (program, events) = script(
            "$line = [Console]::In.ReadLine(); [Console]::Out.WriteLine($line); [Console]::Out.WriteLine('hello?'); \
             [Console]::Error.WriteLine('a word'); [Console]::In.ReadLine() | Out-Null; exit 7",
        );
        let request = Message::request(1, "hello", json!({ "name": "più" }));
        assert!(program.send(&request));
        let mut first = vec![next(&events), next(&events), next(&events)];
        first.sort_by_key(|event| !matches!(event, Event::Message(_)));
        assert_eq!(first[0], Event::Message(request.clone()));
        assert!(first.contains(&Event::Log("a word".into())), "{first:?}");
        assert!(first.iter().any(|event| matches!(event, Event::Wrong(text) if text.contains("hello?"))), "{first:?}");
        program.send(&request);
        assert_eq!(next(&events), Event::Ended(Some(7)));
    }

    #[test]
    fn a_program_ends_with_who_started_it() {
        let (program, events) = script("while ($true) { Start-Sleep 1 }");
        // It reads nothing: writing a lot must not stop us.
        let large = Message::news("news", json!("x".repeat(1024 * 1024)));
        for _ in 0..8 {
            assert!(program.send(&large));
        }
        drop(program);
        assert!(matches!(next(&events), Event::Ended(_)));
    }

    #[test]
    fn a_linked_program_runs_from_a_copy() {
        let folder = std::env::temp_dir().join(format!("oxide_addon_stage_{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let program = folder.join("sway.exe");
        std::fs::write(&program, "1").unwrap();
        let first = stage(&program).unwrap();
        assert!(is_staged(&first.file_name().unwrap().to_string_lossy()) && first.parent() == Some(&folder));
        std::thread::sleep(Duration::from_millis(2));
        let second = stage(&program).unwrap();
        assert!(!first.exists() && second.exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
