//! Il ciclo di hot-restart: build → snapshot → riavvio → ripristino.

use crate::brp::BrpClient;
use crate::cargo::{self, BuildEvent, BuildOptions, BuildOutcome, Project};
use crate::process::{GameLogLine, GameProcess, LaunchOptions};
use anyhow::{Context as _, Result, bail};
use oxide_protocol::devloop::{RestoreReport, methods as devloop_methods};
use oxide_protocol::methods;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Configurazione di una sessione di sviluppo.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub build: BuildOptions,
    /// HWND dell'editor che ospita il viewport; `None` per una finestra normale.
    pub parent_hwnd: Option<isize>,
    /// Se `false` il gioco riparte sempre da zero.
    pub preserve_state: bool,
    pub capture_output: bool,
    pub extra_args: Vec<String>,
    /// Quanto aspettare che il gioco risponda via BRP dopo l'avvio.
    pub ready_timeout: Duration,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            build: BuildOptions::default(),
            parent_hwnd: None,
            preserve_state: true,
            capture_output: false,
            extra_args: Vec::new(),
            ready_timeout: Duration::from_secs(60),
        }
    }
}

/// Tutto ciò che la sessione comunica a chi la ospita (terminale o editor).
#[derive(Debug, Clone)]
pub enum DevEvent {
    BuildStarted,
    Build(BuildEvent),
    BuildFinished { success: bool, duration: Duration },
    SnapshotTaken { bytes: usize, duration: Duration },
    SnapshotFailed(String),
    GameStarted { pid: u32, brp_port: u16 },
    GameReady { restore: Option<RestoreReport> },
    GameLog(GameLogLine),
}

/// Tempi di un ciclo completo.
#[derive(Debug, Clone, Default)]
pub struct CycleTimings {
    pub build: Duration,
    pub snapshot: Duration,
    /// Dall'avvio del nuovo processo alla prima risposta BRP (stato già ripristinato).
    pub restart: Duration,
    pub total: Duration,
}

#[derive(Debug, Clone)]
pub enum CycleOutcome {
    /// La build è fallita: il gioco precedente, se c'era, è ancora in esecuzione.
    BuildFailed(BuildOutcome),
    Restarted {
        build: BuildOutcome,
        restore: Option<RestoreReport>,
        timings: CycleTimings,
    },
}

pub type EventSink = Arc<dyn Fn(DevEvent) + Send + Sync>;

pub struct DevSession {
    pub project: Project,
    pub options: SessionOptions,
    game: Option<GameProcess>,
    events: EventSink,
}

impl DevSession {
    pub fn new(project: Project, options: SessionOptions, events: EventSink) -> Self {
        Self {
            project,
            options,
            game: None,
            events,
        }
    }

    pub fn game_port(&self) -> Option<u16> {
        self.game.as_ref().map(|g| g.brp_port)
    }

    fn snapshot_path(&self) -> PathBuf {
        self.project.devloop_dir().join("snapshot.json")
    }

    /// Un ciclo completo. Al primo giro (nessun gioco attivo) è un semplice avvio.
    pub fn cycle(&mut self) -> Result<CycleOutcome> {
        let started = Instant::now();
        let events = self.events.clone();
        events(DevEvent::BuildStarted);
        let build = cargo::build(&self.project, &self.options.build, |e| events(DevEvent::Build(e)))?;
        events(DevEvent::BuildFinished {
            success: build.success,
            duration: build.duration,
        });
        let Some(executable) = build.executable.clone() else {
            return Ok(CycleOutcome::BuildFailed(build));
        };

        // Lo snapshot si prende solo ora, a build riuscita: è lo stato più
        // recente possibile e il gioco è rimasto giocabile durante la build.
        let snapshot_started = Instant::now();
        let restore_from = if self.options.preserve_state {
            self.take_snapshot()
        } else {
            None
        };
        let snapshot_time = snapshot_started.elapsed();
        if let Some(old) = self.game.take() {
            old.kill();
        }

        let restart_started = Instant::now();
        let restore = self.launch(&executable, restore_from)?;
        let restart = restart_started.elapsed();
        Ok(CycleOutcome::Restarted {
            timings: CycleTimings {
                build: build.duration,
                snapshot: snapshot_time,
                restart,
                total: started.elapsed(),
            },
            build,
            restore,
        })
    }

    /// Chiede lo snapshot al gioco attivo e lo salva su disco.
    fn take_snapshot(&mut self) -> Option<PathBuf> {
        let game = self.game.as_mut()?;
        if game.exit_status().is_some() {
            return None;
        }
        let started = Instant::now();
        let client = BrpClient::new(game.brp_port, Duration::from_secs(10));
        let result = client
            .call(devloop_methods::SNAPSHOT, None)
            .and_then(|snapshot| {
                let bytes = serde_json::to_vec(&snapshot)?;
                let path = self.snapshot_path();
                std::fs::create_dir_all(path.parent().expect("ha un genitore"))?;
                std::fs::write(&path, &bytes)?;
                Ok((path, bytes.len()))
            });
        match result {
            Ok((path, bytes)) => {
                (self.events)(DevEvent::SnapshotTaken {
                    bytes,
                    duration: started.elapsed(),
                });
                Some(path)
            }
            Err(err) => {
                (self.events)(DevEvent::SnapshotFailed(format!("{err:#}")));
                None
            }
        }
    }

    fn launch(&mut self, executable: &std::path::Path, restore: Option<PathBuf>) -> Result<Option<RestoreReport>> {
        let events = self.events.clone();
        let options = LaunchOptions {
            parent_hwnd: self.options.parent_hwnd,
            restore_snapshot: restore.clone(),
            project_dir: self.project.dir.clone(),
            capture_output: self.options.capture_output,
            extra_args: self.options.extra_args.clone(),
        };
        let mut game = GameProcess::launch(
            executable,
            &self.project.devloop_dir().join("run"),
            &options,
            move |line| events(DevEvent::GameLog(line)),
        )?;
        (self.events)(DevEvent::GameStarted {
            pid: game.pid(),
            brp_port: game.brp_port,
        });

        let client = BrpClient::new(game.brp_port, Duration::from_millis(500));
        let deadline = Instant::now() + self.options.ready_timeout;
        loop {
            // `oxide.hello` risponde solo quando l'app esegue già i suoi frame:
            // a quel punto `PostStartup`, e quindi il ripristino, è passato.
            if client.call(methods::HELLO, None).is_ok() {
                break;
            }
            if let Some(status) = game.exit_status() {
                bail!("il gioco è terminato durante l'avvio ({status})");
            }
            if Instant::now() > deadline {
                bail!("il gioco non risponde via BRP dopo {:?}", self.options.ready_timeout);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let report = match restore {
            Some(_) => client
                .call(devloop_methods::RESTORE_REPORT, None)
                .ok()
                .and_then(|value| serde_json::from_value::<Option<RestoreReport>>(value).ok())
                .flatten(),
            None => None,
        };
        (self.events)(DevEvent::GameReady {
            restore: report.clone(),
        });
        self.game = Some(game);
        Ok(report)
    }

    /// `Some` se il gioco è terminato da solo (crash, chiusura della finestra).
    pub fn poll_exit(&mut self) -> Option<std::process::ExitStatus> {
        let status = self.game.as_mut()?.exit_status()?;
        self.game = None;
        Some(status)
    }

    pub fn stop(&mut self) {
        if let Some(game) = self.game.take() {
            game.kill();
        }
    }
}

impl Drop for DevSession {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Snapshot manuale, senza ciclo: utile all'editor per un "salva stato".
pub fn snapshot(port: u16) -> Result<serde_json::Value> {
    BrpClient::new(port, Duration::from_secs(10))
        .call(devloop_methods::SNAPSHOT, None)
        .context("snapshot")
}
