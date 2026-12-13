//! Il processo di gioco lanciato dall'orchestratore.
//!
//! Non si esegue mai l'eseguibile nella cartella di cargo: se ne fa una copia
//! in `target/oxide-dev/run`. Su Windows un eseguibile in uso non si può
//! sovrascrivere, e così la build successiva gira mentre il gioco vecchio è
//! ancora vivo. Se la build fallisce, il gioco resta lì com'era.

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
    /// HWND dell'editor, quando il gioco va agganciato al viewport.
    pub parent_hwnd: Option<isize>,
    /// Snapshot da ripristinare all'avvio.
    pub restore_snapshot: Option<PathBuf>,
    /// Cartella del progetto: Bevy la usa come radice degli asset.
    pub project_dir: PathBuf,
    /// Cattura stdout/stderr del gioco invece di ereditarli.
    pub capture_output: bool,
    /// Argomenti propri del gioco.
    pub extra_args: Vec<String>,
}

/// Una riga di log del gioco, quando l'output è catturato.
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
    /// Copia `built` nella cartella `run_dir` e la avvia. `on_log` riceve le
    /// righe del gioco quando `capture_output` è attivo.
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
            show: false,
        };
        let mut command = Command::new(&executable);
        command
            .args(launch.to_args())
            .args(&options.extra_args)
            .current_dir(&options.project_dir)
            // Bevy cerca gli asset in CARGO_MANIFEST_DIR prima che accanto all'eseguibile.
            .env("CARGO_MANIFEST_DIR", &options.project_dir)
            // Le DLL di un'eventuale `dynamic_linking` restano nella cartella di cargo.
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

    /// `Some` se il processo è già terminato.
    pub fn exit_status(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    pub fn kill(mut self) {
        self.terminate();
    }

    fn terminate(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Ora che il processo è chiuso la sua copia si può cancellare.
        let _ = std::fs::remove_file(&self.executable);
    }
}

impl Drop for GameProcess {
    fn drop(&mut self) {
        self.terminate();
        let _ = &self.job;
    }
}

/// Copia l'eseguibile con un nome nuovo a ogni avvio: la copia precedente può
/// essere ancora in uso dal processo che sta per essere sostituito.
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
    // Copie orfane di sessioni precedenti: quelle in uso falliscono e restano.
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

/// Il processo assegnato, con i suoi figli, termina quando questo handle si
/// chiude, anche se l'orchestratore crasha o viene ucciso senza eseguire `Drop`.
pub struct KillOnCloseJob(HANDLE);

impl KillOnCloseJob {
    pub fn new() -> windows::core::Result<Self> {
        // SAFETY: chiamate Win32 con argomenti validi; l'handle restituito è
        // posseduto da `Self` e chiuso in `Drop`.
        unsafe {
            let job = Self(CreateJobObjectW(None, PCWSTR::null())?);
            job.set_limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)?;
            Ok(job)
        }
    }

    fn set_limits(&self, flags: JOB_OBJECT_LIMIT) -> windows::core::Result<()> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: l'handle è nostro e `info` vive per tutta la chiamata.
        unsafe {
            SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }
    }

    /// Il lavoro è finito: ciò che è rimasto acceso continua. Il linker, per
    /// esempio, lascia un servizio che può essere in uso da un'altra build.
    pub fn release(self) {
        let _ = self.set_limits(JOB_OBJECT_LIMIT::default());
    }

    pub fn assign(&self, child: &Child) -> windows::core::Result<()> {
        // SAFETY: `child` è vivo per tutta la chiamata, quindi il suo handle è valido.
        unsafe { AssignProcessToJobObject(self.0, HANDLE(child.as_raw_handle() as *mut c_void)) }
    }
}

/// Un processo che non deve sopravvivere a chi l'ha lanciato: tenere il
/// risultato finché serve, e [`KillOnCloseJob::release`] alla fine. Se Windows non lo permette, il processo va avanti da sé.
pub fn bind_to_us(child: &Child) -> Option<KillOnCloseJob> {
    let job = KillOnCloseJob::new().ok()?;
    job.assign(child).ok()?;
    Some(job)
}

impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        // SAFETY: l'handle è nostro e viene chiuso una sola volta.
        let _ = unsafe { CloseHandle(self.0) };
    }
}
