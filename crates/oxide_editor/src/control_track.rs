//! `track.*` of the control API: the offline analysis of the music tracks
//! of the Content (`oxide_beat`, `<track>.oxbeat`). The editor works on the
//! files and then reimports the track, so the running game gets the new
//! analysis like any changed asset.

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_protocol::editor_control::methods;
use oxide_protocol::track::{TrackAnalysis, TrackAnalysisView, TrackEdit};
use serde_json::{Value, json};

use crate::control::Step;
use crate::project::ProjectState;

/// `Some` if the method is one of these.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let result = match method {
        methods::TRACK_ANALYSIS => analysis(params, cx),
        methods::TRACK_ANALYZE => analyze(params, cx),
        methods::TRACK_EDIT => edit(params, cx),
        _ => return None,
    };
    Some(result)
}

/// The Content path of a track (`path`) and its file.
pub fn track_file(params: &Value, cx: &App) -> Result<(String, PathBuf)> {
    let path = params.get("path").and_then(Value::as_str).context("missing string parameter \"path\" (a track of the Content)")?;
    let path = path.replace('\\', "/").trim_start_matches('/').to_owned();
    let state = ProjectState::global(cx);
    let s = state.read(cx);
    let open = s.current.as_ref().context("no project is open: use project.open or project.new")?;
    let record = open.record(&path).with_context(|| format!("no asset {path:?} in Content"))?;
    if record.kind != oxide_project::AssetKind::Audio {
        bail!("{path} is not an audio track");
    }
    Ok((path.clone(), open.content_dir().join(&path)))
}

/// The analysis as the control API shows it.
pub fn view(path: &str, analysis: &TrackAnalysis) -> Value {
    serde_json::to_value(TrackAnalysisView::new(path, analysis)).unwrap_or(Value::Null)
}

fn analysis(params: &Value, cx: &mut App) -> Result<Step> {
    let (path, file) = track_file(params, cx)?;
    let columns = params.get("waveform").and_then(Value::as_u64).map(|n| n.clamp(16, 8192) as usize);
    Ok(Step::Offload {
        work: Box::new(move || {
            let analysis = oxide_beat::refresh(&file, false)?.analysis;
            let mut value = view(&path, &analysis);
            if let Some(columns) = columns {
                let audio = oxide_beat::decode(&std::fs::read(&file)?)?;
                value["waveform"] = json!(oxide_beat::waveform(&audio, columns).into_iter().map(|(peak, low)| [peak, low]).collect::<Vec<_>>());
            }
            Ok(value)
        }),
        after: None,
    })
}

fn analyze(params: &Value, cx: &mut App) -> Result<Step> {
    let (path, file) = track_file(params, cx)?;
    let reimport = path.clone();
    Ok(Step::Offload {
        work: Box::new(move || {
            let started = std::time::Instant::now();
            let analysis = oxide_beat::refresh(&file, true)?.analysis;
            let mut value = view(&path, &analysis);
            value["seconds"] = json!(started.elapsed().as_secs_f64());
            Ok(value)
        }),
        after: Some(Box::new(move |_, cx| reimport_track(reimport, cx))),
    })
}

fn edit(params: &Value, cx: &mut App) -> Result<Step> {
    let (path, file) = track_file(params, cx)?;
    let mut edit: TrackEdit = serde_json::from_value(params.clone()).context("invalid correction (see editor.help)")?;
    edit.path = path.clone();
    let analysis = oxide_beat::edit(&file, &edit)?;
    reimport_track(path.clone(), cx);
    crate::panels::track_timeline::analysis_changed(&path, cx);
    Ok(Step::Done(view(&path, &analysis)))
}

/// The game reloads the new analysis with the track.
pub fn reimport_track(path: String, cx: &mut App) {
    ProjectState::global(cx).update(cx, |state, cx| state.reimport(vec![path], cx));
}
