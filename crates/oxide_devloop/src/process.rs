//! The game process launched by the orchestrator.
//!
//! The executable is never run from cargo's folder: a copy is made
//! in `target/oxide-dev/run`. On Windows an executable in use cannot be
//! overwritten, so the next build runs while the old game is
//! still alive. If the build fails, the game stays there as it was.

use anyhow::{Context as _, Result};
use oxide_protocol::LaunchArgs;
use std::ffi::{OsStr, c_void};
use std::io::{BufRead as _, BufReader, Read};
use std::net::TcpListener;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::core::PCWSTR;

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    /// HWND of the editor, when the game must be attached to the viewport.
    pub parent_hwnd: Option<isize>,
    /// Snapshot to restore at launch.
    pub restore_snapshot: Option<PathBuf>,
    /// Project folder: Bevy uses it as the asset root.
    pub project_dir: PathBuf,
    /// Captures the game's stdout/stderr instead of inheriting them.
    pub capture_output: bool,
    /// The game's own arguments.
    pub extra_args: Vec<String>,
}

/// A log line of the game, when the output is captured.
#[derive(Debug, Clone)]
pub struct GameLogLine {
    pub line: String,
    pub stderr: bool,
}

pub struct GameProcess {
    child: Child,
    job: KillOnCloseJob,
    pub brp_port: u16,
    pub executable: PathBuf,
}

impl GameProcess {
    /// Copies `built` into the `run_dir` folder and starts it. `on_log` receives the
    /// game's lines when `capture_output` is on.
    pub fn launch(
        built: &Path,
        run_dir: &Path,
        options: &LaunchOptions,
        on_log: impl Fn(GameLogLine) + Send + Sync + Clone + 'static,
    ) -> Result<Self> {
        let executable = stage_executable(built, run_dir)?;
        let job = KillOnCloseJob::new().context("creating the job object")?;
        let brp_port = free_local_port()?;
        let launch = LaunchArgs {
            parent_hwnd: options.parent_hwnd,
            brp_port: Some(brp_port),
            ..LaunchArgs::default()
        };
        let mut command = Command::new(&executable);
        command
            .args(launch.to_args())
            .args(&options.extra_args)
            .current_dir(&options.project_dir)
            // Bevy looks for assets in CARGO_MANIFEST_DIR before next to the executable.
            .env("CARGO_MANIFEST_DIR", &options.project_dir)
            // The DLLs of a possible `dynamic_linking` stay in cargo's folder.
            .env("PATH", prepend_path(&[built.parent().unwrap_or(built), &built.with_file_name("deps")]));
        match &options.restore_snapshot {
            Some(path) => command.env(oxide_protocol::devloop::ENV_RESTORE_SNAPSHOT, path),
            None => command.env_remove(oxide_protocol::devloop::ENV_RESTORE_SNAPSHOT),
        };
        if options.capture_output {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        crate::cargo::no_console_window(&mut command);
        let mut child = command
            .spawn()
            .with_context(|| format!("could not start {}", executable.display()))?;
        if let Err(err) = job.assign(&child) {
            let _ = child.kill();
            return Err(err).context("assigning the game to the job object");
        }
        if let Some(stdout) = child.stdout.take() {
            forward_lines(stdout, false, on_log.clone());
        }
        if let Some(stderr) = child.stderr.take() {
            forward_lines(stderr, true, on_log);
        }
        Ok(Self {
            child,
            job,
            brp_port,
            executable,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// `Some` if the process has already ended.
    pub fn exit_status(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    pub fn kill(mut self) {
        self.terminate();
    }

    fn terminate(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Now that the process is closed its copy can be deleted.
        let _ = std::fs::remove_file(&self.executable);
    }
}

impl Drop for GameProcess {
    fn drop(&mut self) {
        self.terminate();
        let _ = &self.job;
    }
}

/// Copies the executable under a new name at every launch: the previous copy may
/// still be in use by the process about to be replaced.
pub fn stage_executable(built: &Path, run_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(run_dir)?;
    let stem = built.file_stem().unwrap_or(OsStr::new("game")).to_string_lossy();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let staged = run_dir.join(format!("{stem}-{stamp}.exe"));
    std::fs::copy(built, &staged)
        .with_context(|| format!("copying {} to {}", built.display(), staged.display()))?;
    // Orphan copies of previous sessions: those in use fail to delete and stay.
    if let Ok(entries) = std::fs::read_dir(run_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let ours = path
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix(&format!("{stem}-")))
                .is_some_and(|stamp| stamp.bytes().all(|b| b.is_ascii_digit()) && stamp.len() > 9);
            if ours && path != staged {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    Ok(staged)
}

fn prepend_path(dirs: &[&Path]) -> std::ffi::OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let paths = dirs
        .iter()
        .map(|d| d.to_path_buf())
        .chain(std::env::split_paths(&current));
    std::env::join_paths(paths).unwrap_or(current)
}

fn forward_lines(stream: impl Read + Send + 'static, stderr: bool, on_log: impl Fn(GameLogLine) + Send + 'static) {
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            on_log(GameLogLine { line, stderr });
        }
    });
}

fn free_local_port() -> Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

/// The assigned process, with its children, ends when this handle
/// closes, even if the orchestrator crashes or is killed without running `Drop`.
pub struct KillOnCloseJob(HANDLE);

// SAFETY: the handle of a job object belongs to the process, not to a thread.
unsafe impl Send for KillOnCloseJob {}
unsafe impl Sync for KillOnCloseJob {}

impl KillOnCloseJob {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: Win32 calls with valid arguments; the returned handle is
        // owned by `Self` and closed in `Drop`.
        unsafe {
            let job = Self(CreateJobObjectW(None, PCWSTR::null())?);
            job.set_limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
            Ok(job)
        }
    }

    fn set_limits(&self, flags: JOB_OBJECT_LIMIT) -> windows::core::Result<()> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: the handle is ours and `info` lives for the whole call.
        unsafe {
            SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
    }

    /// The work is done: whatever is still running goes on. The linker, for
    /// example, leaves a service that may be in use by another build.
    pub fn release(self) {
        let _ = self.set_limits(JOB_OBJECT_LIMIT::default());
    }

    pub fn assign(&self, child: &Child) -> windows::core::Result<()> {
        // SAFETY: `child` is alive for the whole call, so its handle is valid.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle() as *mut c_void)) }
    }
}

/// A process that must not outlive whoever launched it: keep the
/// result as long as needed, and [`KillOnCloseJob::release`] at the end. If Windows does not allow it, the process goes on by itself.
pub fn bind_to_us(child: &Child) -> Option<KillOnCloseJob> {
    let job = KillOnCloseJob::new().ok()?;
    job.assign(child).ok()?;
    Some(job)
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and is closed only once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// The programs started from now on do not keep our own input and output open. Without
/// this, a program that goes on after us holds the pipe we write to, and whoever reads it
/// (a script, an agent) waits for that program to close.
pub fn keep_own_streams() {
    use windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
    use windows::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
    for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // Without a console there is no handle, and nothing to do.
        unsafe {
            if let Ok(handle) = GetStdHandle(stream) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
}
