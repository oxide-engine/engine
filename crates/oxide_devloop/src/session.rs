//! The hot-restart cycle: build → snapshot → restart → restore.

use crate::brp::BrpClient;
use crate::cargo::{self, BuildEvent, BuildOptions, BuildOutcome, Project};
use crate::process::{GameLogLine, GameProcess, LaunchOptions};
use anyhow::{Context as _, Result, bail};
use oxide_protocol::devloop::{RestoreReport, methods as devloop_methods};
use oxide_protocol::methods;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Configuration of a development session.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub build: BuildOptions,
    /// HWND of the editor that hosts the viewport; `None` for a normal window.
    pub parent_hwnd: Option<isize>,
    /// If `false` the game always restarts from scratch.
    pub preserve_state: bool,
    pub capture_output: bool,
    pub extra_args: Vec<String>,
    /// How long to wait for the game to answer over BRP after launch.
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

/// Everything the session reports to whoever hosts it (terminal or editor).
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

/// Timings of a full cycle.
#[derive(Debug, Clone, Default)]
pub struct CycleTimings {
    pub build: Duration,
    pub snapshot: Duration,
    /// From the start of the new process to the first BRP reply (state already restored).
    pub restart: Duration,
    pub total: Duration,
}

#[derive(Debug, Clone)]
pub enum CycleOutcome {
    /// The build failed: the previous game, if there was one, is still running.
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

    /// A full cycle. On the first round (no active game) it is a plain launch.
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

        // The snapshot is taken only now, after a successful build: it is the
        // most recent state possible and the game stayed playable during the build.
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

    /// Asks the active game for a snapshot and saves it to disk.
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
                std::fs::create_dir_all(path.parent().expect("has a parent"))?;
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
            // `oxide.hello` answers only when the app is already running its frames:
            // by then `PostStartup`, and so the restore, has passed.
            if client.call(methods::HELLO, None).is_ok() {
                break;
            }
            if let Some(status) = game.exit_status() {
                bail!("the game exited while starting ({status})");
            }
            if Instant::now() > deadline {
                bail!("the game did not answer over BRP after {:?}", self.options.ready_timeout);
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

    /// `Some` if the game ended on its own (crash, window closed).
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

/// Manual snapshot, without a cycle: useful to the editor for a "save state".
pub fn snapshot(port: u16) -> Result<serde_json::Value> {
    BrpClient::new(port, Duration::from_secs(10))
        .call(devloop_methods::SNAPSHOT, None)
        .context("snapshot")
}
