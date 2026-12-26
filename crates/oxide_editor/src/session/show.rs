//! Show mode (`docs/live.md`, "Phase 4 decisions").
//!
//! - In the editor: Play starts and the game opens every enabled output on
//!   its monitor; the editor stays the operator's console (viewport, Live
//!   panel, Outputs panel, control API). Stop ends it.
//! - Without the editor: the same game runs on its own with `--oxide-show`
//!   (outputs on their monitors, its window as the operator's view). It is
//!   not tied to the editor, so the editor can be closed; `show.brp` still
//!   reaches it while the editor is open.

use super::*;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};

/// No console window for the game.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Out of the editor's job object (if the editor runs in one that allows it).
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// A show started with "Launch Show Without Editor".
pub struct LaunchedShow {
    child: Child,
    pub port: u16,
    client: Arc<BrpClient>,
}

impl Session {
    /// `show.start`: Play (if not playing) and show mode in the game.
    pub fn start_show(&mut self, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(self.client().is_some(), "the level is still loading");
        if self.playing {
            self.send_show_mode(true, cx);
        } else {
            self.show_pending = true;
            self.play(cx);
        }
        Ok(())
    }

    /// `show.stop`: show mode off and Play stops.
    pub fn stop_show(&mut self, cx: &mut Context<Self>) {
        self.show_pending = false;
        self.send_show_mode(false, cx);
        self.stop(cx);
    }

    /// Show mode is on in the game (as far as the editor knows).
    pub fn showing(&self) -> bool {
        self.show_on && self.playing
    }

    pub(super) fn send_show_mode(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_on = show;
        let Some(client) = self.client() else { return };
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { client.call(oxide_protocol::outputs::methods::SHOW, Some(json!({ "show": show }))) }).await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.show_on = false;
                    this.log.editor(Level::Warn, trf("Show mode: {error}", &[("error", &format!("{err:#}"))]));
                } else if show {
                    this.log.editor(Level::Info, tr("Show started: the outputs are on their monitors"));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// `show.launch`: the game on its own, in show mode.
    pub fn launch_show(&mut self, cx: &mut Context<Self>) -> Result<Value> {
        if let Some(show) = self.launched_show.as_mut()
            && show.child.try_wait().ok().flatten().is_none()
        {
            anyhow::bail!("a show is already running (process {}): close it first", show.child.id());
        }
        let executable = self.level.executable.clone().filter(|e| e.is_file()).context("the game is not built yet")?;
        let project = ProjectState::global(cx).read(cx).root().map(PathBuf::from).context("no project is open")?;
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let launch = oxide_protocol::LaunchArgs { brp_port: Some(port), show: true, ..Default::default() };
        let spawn = |flags: u32| {
            Command::new(&executable)
                .env("OXIDE_PROJECT", &project)
                .env("NO_COLOR", "1")
                .args(launch.to_args())
                .current_dir(&project)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(flags)
                .spawn()
        };
        let child = spawn(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| spawn(CREATE_NO_WINDOW)).with_context(|| format!("cannot start {}", executable.display()))?;
        let pid = child.id();
        self.log.editor(Level::Info, trf("Show launched on its own (process {pid}): close the editor whenever you like", &[("pid", &pid)]));
        self.launched_show = Some(LaunchedShow { child, port, client: Arc::new(BrpClient::new(port)) });
        cx.notify();
        Ok(json!({ "pid": pid, "port": port, "executable": executable.display().to_string() }))
    }

    pub fn launched_show_status(&mut self) -> Value {
        match self.launched_show.as_mut() {
            Some(show) => match show.child.try_wait().ok().flatten() {
                None => json!({ "running": true, "pid": show.child.id(), "port": show.port }),
                Some(status) => json!({ "running": false, "exit_code": status.code() }),
            },
            None => json!({ "running": false }),
        }
    }

    pub fn launched_show_client(&self) -> Option<Arc<BrpClient>> {
        self.launched_show.as_ref().map(|show| show.client.clone())
    }

    /// `show.close`: ends the show launched with `show.launch` (by its
    /// process, never by name).
    pub fn close_launched_show(&mut self) -> Result<Value> {
        let mut show = self.launched_show.take().context("no show was launched from this editor")?;
        let pid = show.child.id();
        if show.child.try_wait().ok().flatten().is_none() {
            show.child.kill().with_context(|| format!("cannot close process {pid}"))?;
            let _ = show.child.wait();
        }
        self.log.editor(Level::Info, trf("Show closed (process {pid})", &[("pid", &pid)]));
        Ok(json!({ "closed": pid }))
    }

    /// Is a launched show running?
    pub fn launched_show_running(&mut self) -> bool {
        self.launched_show.as_mut().is_some_and(|show| show.child.try_wait().ok().flatten().is_none())
    }
}
