//! The game process started by the editor.

use anyhow::{Context as _, Result};
use oxide_protocol::LaunchArgs;
use std::ffi::c_void;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::Sender;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::core::PCWSTR;

/// No console for the game: the output reaches the editor through pipes.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// A line written by the game on stdout or stderr.
pub struct OutputLine {
    pub stream: Stream,
    pub text: String,
}

pub struct GameProcess {
    child: Child,
    /// The game ends when this handle closes, even if the editor
    /// crashes or is killed without running `Drop`.
    job: KillOnCloseJob,
    pub brp_port: u16,
}

impl GameProcess {
    /// Starts the game attached to `parent_hwnd`. Every line it writes arrives
    /// on `output`, from two dedicated threads.
    /// `project` is the Oxide project folder, passed to the game as
    /// `OXIDE_PROJECT`: the runtime finds the processed assets there.
    /// `cvars` become `--set name=value` (console variables).
    pub fn spawn(
        executable: &Path,
        project: Option<&Path>,
        cvars: &[(String, String)],
        parent_hwnd: isize,
        output: Sender<OutputLine>,
    ) -> Result<Self> {
        let job = KillOnCloseJob::new().context("cannot create the job object")?;
        let brp_port = free_local_port()?;
        let launch = LaunchArgs {
            parent_hwnd: Some(parent_hwnd),
            brp_port: Some(brp_port),
            ..LaunchArgs::default()
        };
        let mut command = Command::new(executable);
        oxide_devloop::cargo::no_console_window(&mut command);
        if let Some(project) = project {
            command.env("OXIDE_PROJECT", project);
        }
        let mut child = command
            .args(launch.to_args())
            .args(cvars.iter().flat_map(|(name, value)| [oxide_protocol::cvar::ARG_SET.to_owned(), format!("{name}={value}")]))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // ANSI colors in the log are not needed: the console colors them itself.
            .env("NO_COLOR", "1")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .with_context(|| format!("cannot start {}", executable.display()))?;
        if let Err(err) = job.assign(&child) {
            let _ = child.kill();
            return Err(err).context("cannot assign the game to its job object");
        }
        if let Some(stdout) = child.stdout.take() {
            forward_lines(stdout, Stream::Stdout, output.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            forward_lines(stderr, Stream::Stderr, output);
        }
        Ok(Self { child, job, brp_port })
    }

    /// `Some` when the process has ended.
    pub fn exit_status(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }
}

impl Drop for GameProcess {
    fn drop(&mut self) {
        // Without waiting for it to vanish: while it loads a level the video driver can
        // take seconds to release it, and the editor would freeze.
        let _ = self.child.kill();
        let _ = &self.job;
    }
}

fn forward_lines(stream: impl Read + Send + 'static, kind: Stream, output: Sender<OutputLine>) {
    let name = match kind {
        Stream::Stdout => "oxide-game-stdout",
        Stream::Stderr => "oxide-game-stderr",
    };
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            match reader.read_until(b'\n', &mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    let text = String::from_utf8_lossy(&buffer).trim_end().to_owned();
                    if output.send(OutputLine { stream: kind, text }).is_err() {
                        return;
                    }
                }
            }
        }
    });
    if let Err(err) = spawned {
        eprintln!("cannot read the game output: {err}");
    }
}

struct KillOnCloseJob(HANDLE);

impl KillOnCloseJob {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: Win32 calls with valid arguments; the returned handle is
        // owned by `Self` and closed in `Drop`.
        unsafe {
            let job = Self(CreateJobObjectW(None, PCWSTR::null())?);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
            Ok(job)
        }
    }

    fn assign(&self, child: &Child) -> windows::core::Result<()> {
        // SAFETY: `child` is alive for the whole call, so its handle is valid.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle() as *mut c_void)) }
    }
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and is closed only once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn free_local_port() -> Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}
