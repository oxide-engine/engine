//! The profiler control API (`profiler.*`) and the Tracy one (`game.tracy`).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_protocol::editor_control::methods;
use oxide_protocol::profiler::{self as profiler_protocol, CaptureState, OverlayMode};
use serde_json::{Value, json};

use crate::brp::BrpClient;
use crate::control::{Step, client};
use crate::project::ProjectState;
use crate::session::Session;

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let result = match method {
        methods::GAME_TRACY => (|| {
            if let Some(enabled) = params.get("enabled") {
                let enabled = enabled.as_bool().context("`enabled` must be true or false")?;
                crate::preferences::set_tracy(enabled, cx);
            }
            let session = Session::global(cx).read(cx);
            let running = session.build_config.map(|_| session.build_tracy);
            Ok(Step::Done(json!({ "enabled": crate::settings::Settings::global(cx).game_tracy, "running": running })))
        })(),
        methods::PROFILER_SNAPSHOT => forward(profiler_protocol::methods::SNAPSHOT, None, cx),
        methods::PROFILER_HISTORY => {
            let since = params.get("since").and_then(Value::as_u64).unwrap_or(0);
            forward(profiler_protocol::methods::HISTORY, Some(json!({ "since": since })), cx)
        }
        methods::PROFILER_OVERLAY => (|| {
            let key = params.get("mode").and_then(Value::as_str).context("`mode`: off, fps, unit, unitgraph or gpu")?;
            let mode = OverlayMode::parse(key).with_context(|| format!("unknown mode {key:?}: off, fps, unit, unitgraph or gpu"))?;
            // The corners are the Editor Preferences' (viewport.stats_position,
            // viewport.stats_graph_position): given here, they change them.
            for (param, preference) in [("corner", "viewport.stats_position"), ("graph_corner", "viewport.stats_graph_position")] {
                if let Some(value) = params.get(param) {
                    crate::preferences::catalog::set(preference, value, cx)?;
                }
            }
            let request = crate::session::stats_request(mode, cx);
            let client = client(cx)?;
            Ok(Step::Offload {
                work: Box::new(move || {
                    client.call(profiler_protocol::methods::OVERLAY, Some(json!(request)))?;
                    Ok(json!(request))
                }),
                // The viewport Stats menu shows the choice.
                after: Some(Box::new(move |_: &Value, cx: &mut App| {
                    Session::global(cx).update(cx, |session, cx| {
                        session.stats_overlay = mode;
                        cx.notify();
                    });
                })),
            })
        })(),
        methods::PROFILER_CAPTURE => (|| {
            let frames = params.get("frames").and_then(Value::as_u64).context("`frames`: how many frames to capture")?;
            if frames == 0 || frames > 10_000 {
                bail!("`frames` must be between 1 and 10000");
            }
            let path = match params.get("path").and_then(Value::as_str) {
                Some(path) => PathBuf::from(path),
                None => default_capture_path(cx)?,
            };
            let client = client(cx)?;
            Ok(Step::Offload {
                work: Box::new(move || {
                    let capture = capture(&client, frames as u32)?;
                    write_csv(&capture, &path)?;
                    Ok(summary(&capture, &path))
                }),
                after: None,
            })
        })(),
        _ => return None,
    };
    Some(result)
}

fn forward(method: &'static str, params: Option<Value>, cx: &App) -> Result<Step> {
    let client = client(cx)?;
    Ok(Step::Offload { work: Box::new(move || client.call(method, params)), after: None })
}

/// `Saved/Profiling/capture-<date>.csv` of the open project.
pub fn default_capture_path(cx: &App) -> Result<PathBuf> {
    let project = ProjectState::global(cx).read(cx);
    let project = project.current.as_ref().context("no project is open: pass a `path`")?;
    Ok(project.project.profiling_dir().join(format!("capture-{}.csv", crate::win32::local_timestamp())))
}

/// Starts the capture and waits until the game has recorded all the frames.
/// Runs on a worker thread (control API) or in the background (panel).
pub fn capture(client: &BrpClient, frames: u32) -> Result<CaptureState> {
    client.call(profiler_protocol::methods::CAPTURE, Some(json!({ "frames": frames })))?;
    // A slow frame (loading) can last seconds: the wait is
    // proportional, with a minimum.
    let deadline = Instant::now() + Duration::from_secs(20) + Duration::from_millis(u64::from(frames) * 200);
    loop {
        std::thread::sleep(Duration::from_millis(150));
        let value = client.call(profiler_protocol::methods::CAPTURE_RESULT, None)?;
        let state: CaptureState = serde_json::from_value(value)?;
        if state.done() {
            return Ok(state);
        }
        if Instant::now() > deadline {
            bail!("the game captured only {} of {frames} frames in time", state.frames.len());
        }
    }
}

pub fn write_csv(capture: &CaptureState, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).with_context(|| format!("cannot create {}", parent.display()))?;
    }
    std::fs::write(path, capture.to_csv()).with_context(|| format!("cannot write {}", path.display()))
}

fn summary(capture: &CaptureState, path: &Path) -> Value {
    let n = capture.frames.len().max(1) as f64;
    let mean = |pick: &dyn Fn(&profiler_protocol::FrameSample) -> f32| capture.frames.iter().map(|f| f64::from(pick(&f.sample))).sum::<f64>() / n;
    let worst = capture.frames.iter().map(|f| f64::from(f.sample.frame_ms)).fold(0.0, f64::max);
    json!({
        "path": path,
        "frames": capture.frames.len(),
        "frame_ms": mean(&|s| s.frame_ms),
        "worst_frame_ms": worst,
        "game_cpu_ms": mean(&|s| s.game_ms),
        "render_cpu_ms": mean(&|s| s.render_ms),
        "gpu_ms": mean(&|s| s.gpu_ms),
        "cpu_columns": capture.cpu_columns,
        "gpu_columns": capture.gpu_columns,
    })
}
