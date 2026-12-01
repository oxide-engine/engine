//! Il processo di gioco avviato dall'editor.

use anyhow::{Context as _, Result};
use oxide_protocol::LaunchArgs;
use std::ffi::c_void;
use std::net::TcpListener;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::core::PCWSTR;

pub struct GameProcess {
    child: Child,
    /// Il gioco termina quando questo handle si chiude, anche se l'editor
    /// crasha o viene ucciso senza eseguire `Drop`.
    job: KillOnCloseJob,
    pub brp_port: u16,
}

impl GameProcess {
    pub fn spawn(executable: &Path, parent_hwnd: isize) -> Result<Self> {
        let job = KillOnCloseJob::new().context("creazione del job object")?;
        let brp_port = free_local_port()?;
        let launch = LaunchArgs {
            parent_hwnd: Some(parent_hwnd),
            brp_port: Some(brp_port),
        };
        let mut child = Command::new(executable)
            .args(launch.to_args())
            .spawn()
            .with_context(|| format!("impossibile avviare {}", executable.display()))?;
        if let Err(err) = job.assign(&child) {
            let _ = child.kill();
            return Err(err).context("assegnazione del gioco al job object");
        }
        Ok(Self { child, job, brp_port })
    }
}

impl Drop for GameProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = &self.job;
    }
}

struct KillOnCloseJob(HANDLE);

impl KillOnCloseJob {
    fn new() -> windows::core::Result<Self> {
        // SAFETY: chiamate Win32 con argomenti validi; l'handle restituito è
        // posseduto da `Self` e chiuso in `Drop`.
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
        // SAFETY: `child` è vivo per tutta la chiamata, quindi il suo handle è valido.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle() as *mut c_void)) }
    }
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        // SAFETY: l'handle è nostro e viene chiuso una sola volta.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Il gioco da avviare: il primo argomento dell'editor oppure, in mancanza,
/// `sandbox.exe` accanto all'eseguibile dell'editor.
pub fn default_game_executable() -> Result<PathBuf> {
    if let Some(path) = std::env::args_os().nth(1) {
        return Ok(PathBuf::from(path));
    }
    let editor = std::env::current_exe()?;
    let dir = editor.parent().context("l'editor non ha una cartella")?;
    Ok(dir.join("sandbox.exe"))
}

fn free_local_port() -> Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}
