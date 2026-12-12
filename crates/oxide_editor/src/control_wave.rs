//! Control API of the waveform editor (`wave.*`): an agent edits a clip as the
//! user would in the document, with undo, and reads the measures.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use gpui::{App, Entity};
use oxide_protocol::editor_control::methods;
use oxide_protocol::wave::WaveEdit;
use oxide_wave::Measures;
use oxide_wave::wav::SampleFormat;
use serde_json::{Map, Value, json};

use crate::project::ProjectState;
use crate::waveform::document::analyse;
use crate::waveform::editor::ExportOptions;
use crate::waveform::view::{Span, Units};
use crate::waveform::{self, WaveformEditor};
use crate::workspace::Workspace;

/// `Some` if the method belongs here.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Value>> {
    method.starts_with("wave.").then(|| run(method, params, cx))
}

/// The editor of the clip, opening its document.
fn editor(params: &Value, cx: &mut App) -> Result<Entity<WaveformEditor>> {
    let (path, _) = crate::control_track::track_file(params, cx)?;
    let editor = match waveform::editor_for(&path) {
        Some(editor) => editor,
        None => {
            let workspace = Workspace::try_global(cx).context("no project is open")?;
            workspace.update(cx, |workspace, cx| workspace.open_asset_document(path.clone(), cx)).with_context(|| format!("{path} is not in the Content folder"))?;
            // The panel makes the editor at its first drawing: here it is needed now.
            waveform::ensure_editor(&path, cx).map_err(|error| anyhow::anyhow!(error))?
        }
    };
    editor.update(cx, |editor, cx| editor.load_now(cx))?;
    Ok(editor)
}

fn number(params: &Value, name: &str) -> Option<f64> {
    params.get(name).and_then(Value::as_f64)
}

fn pair(params: &Value, name: &str) -> Result<Option<(f64, f64)>> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let [start, end]: [f64; 2] = serde_json::from_value(value.clone()).with_context(|| format!("{name} is [start, end] in seconds"))?;
            ensure!(end > start, "{name}: the end must come after the start");
            Ok(Some((start, end)))
        }
    }
}

fn measures(measures: &Measures) -> Value {
    json!({
        "lufs": measures.lufs,
        "momentary_max_lufs": measures.momentary_max,
        "sample_peak_db": measures.peak_db,
        "rms_db": measures.rms_db,
        "clipped_samples": measures.clipped,
        "dc_offset": measures.dc_offset,
        "zero_crossings_per_second": measures.zero_crossings_per_second,
    })
}

fn state(editor: &WaveformEditor) -> Value {
    let doc = &editor.doc;
    let Some(clip) = &doc.clip else { return Value::Null };
    // Asked now, not when the background calculation ends.
    let analysis = editor.analysis().copied().unwrap_or_else(|| analyse(clip, doc.edit()));
    let cues = doc.cues();
    json!({
        "path": doc.path,
        "dirty": doc.is_dirty(),
        "can_undo": doc.can_undo(),
        "can_redo": doc.can_redo(),
        "duration": doc.duration(),
        "frames": clip.sound.frames.len(),
        "sample_rate": clip.sound.sample_rate,
        "channels": clip.sound.channels(),
        "edit": doc.edit(),
        "source": measures(&analysis.source),
        "result": measures(&analysis.result),
        "gain_db": analysis.gain.db,
        "gain_limited": analysis.gain.limited.map(|limit| format!("{limit:?}")),
        "game": { "markers": cues.markers, "loops": cues.loops, "play_loop": cues.play_loop },
        "playing": editor.is_playing(),
        "cursor": editor.playhead_now(),
        "looping": editor.looping,
        "selection": editor.selection,
        "view": editor.span.map(|span| [span.start, span.end]),
    })
}

/// The edits with the fields of `params` in place of theirs. Objects are
/// merged: `{"fade_in": {"seconds": 1}}` keeps the curve.
fn merged(edit: &WaveEdit, params: &Map<String, Value>) -> Result<WaveEdit> {
    const FIELDS: [&str; 8] = ["trim_start", "trim_end", "fade_in", "fade_out", "normalize", "markers", "loops", "play_loop"];
    let mut value = serde_json::to_value(edit)?;
    for field in FIELDS {
        let Some(new) = params.get(field) else { continue };
        match (&mut value[field], new) {
            (Value::Object(old), Value::Object(new)) => old.extend(new.clone()),
            // Normalisation turned on: the usual target of the measure.
            (slot, Value::Object(new)) if field == "normalize" => {
                let mode = new.get("mode").and_then(Value::as_str).unwrap_or("peak");
                let mode = oxide_protocol::wave::LoudnessMode::parse(mode).with_context(|| format!("unknown measure {mode:?}: peak, rms or lufs"))?;
                let mut full = json!({ "mode": mode, "target": mode.default_target() });
                full.as_object_mut().expect("made above").extend(new.clone());
                *slot = full;
            }
            (slot, new) => *slot = new.clone(),
        }
    }
    serde_json::from_value(value).context("invalid edit (see editor.help)")
}

fn edit(editor: &mut WaveformEditor, params: &Value, cx: &mut gpui::Context<WaveformEditor>) -> Result<Value> {
    let fields = params.as_object().context("parameters required")?;
    let flag = |name: &str| params.get(name).and_then(Value::as_bool) == Some(true);
    if flag("undo") {
        ensure!(editor.undo(cx), "nothing to undo");
    }
    if flag("redo") {
        ensure!(editor.redo(cx), "nothing to redo");
    }
    let base = if flag("reset") { WaveEdit::default() } else { editor.doc.edit().clone() };
    let mut new = merged(&base, fields)?;
    if params.get("trim_start").is_some() || params.get("trim_end").is_some() {
        let duration = editor.doc.duration();
        ensure!((0.0..duration).contains(&new.trim_start), "trim_start: the clip lasts {duration} s");
        ensure!(new.trim_end.is_none_or(|end| end > new.trim_start), "trim_end must come after trim_start");
    }
    if let Some(name) = params.get("remove_marker").and_then(Value::as_str) {
        ensure!(new.markers.iter().any(|marker| marker.name == name), "no marker {name:?}");
        new.markers.retain(|marker| marker.name != name);
    }
    if let Some(name) = params.get("remove_loop").and_then(Value::as_str) {
        ensure!(new.loops.iter().any(|region| region.name == name), "no loop region {name:?}");
        new.loops.retain(|region| region.name != name);
    }
    let name = params.get("name").and_then(Value::as_str);
    // The region that plays can be the one this call adds.
    let play_new = params.get("add_loop").is_some() && name.is_some() && params.get("play_loop").and_then(Value::as_str) == name;
    if play_new {
        new.play_loop = base.play_loop.clone();
    } else if let Some(name) = params.get("play_loop").and_then(Value::as_str) {
        ensure!(new.loops.iter().any(|region| region.name == name), "no loop region {name:?}");
    }
    editor.change(|edit| *edit = new, cx);

    let mut added = Value::Null;
    if let Some(at) = number(params, "add_marker") {
        added = json!(editor.add_marker(at, name, cx));
    }
    if let Some(range) = pair(params, "add_loop")? {
        let region = editor.add_loop(Some(range), name, cx).context("the loop region is too short")?;
        if play_new {
            editor.change(|edit| edit.play_loop = Some(region.clone()), cx);
        }
        added = json!(region);
    }
    if params.get("save").and_then(Value::as_bool) != Some(false) && editor.doc.is_dirty() {
        ensure!(editor.save(cx), "cannot save the edits of {}", editor.doc.path);
    }
    let mut answer = state(editor);
    if !added.is_null() {
        answer["added"] = added;
    }
    Ok(answer)
}

fn export(editor: &mut WaveformEditor, content: &Path, params: &Value, cx: &mut gpui::Context<WaveformEditor>) -> Result<Value> {
    let channels = match params.get("channels") {
        None | Some(Value::Null) => None,
        Some(value) => Some(match value.as_u64() {
            Some(1) => 1,
            Some(2) => 2,
            _ => bail!("channels is 1 (mono) or 2 (stereo)"),
        }),
    };
    let format = match params.get("format").and_then(Value::as_str) {
        None | Some("pcm16") => SampleFormat::Pcm16,
        Some("pcm24") => SampleFormat::Pcm24,
        Some("float32") => SampleFormat::Float32,
        Some(other) => bail!("unknown format {other:?}: pcm16, pcm24 or float32"),
    };
    let metadata = params.get("metadata").and_then(Value::as_bool).unwrap_or(true);
    // A Content path, as everywhere, or a full one; next to the clip without.
    let file = match params.get("to").and_then(Value::as_str) {
        Some(to) => content.join(to),
        None => editor.doc.file.with_file_name(editor.export_name()),
    };
    let file = if file.extension().is_some() { file } else { file.with_extension("wav") };
    editor.export_to(&file, ExportOptions { channels, format, metadata }, cx)?;
    Ok(json!({ "file": file, "bytes": std::fs::metadata(&file)?.len() }))
}

fn run(method: &str, params: &Value, cx: &mut App) -> Result<Value> {
    if method == methods::WAVE_LIST {
        return Ok(waveform::open_editors().into_iter().map(|(path, editor)| json!({ "path": path, "dirty": editor.read(cx).doc.is_dirty() })).collect());
    }
    let editor = editor(params, cx)?;
    let content = ProjectState::global(cx).read(cx).current.as_ref().context("no project is open")?.content_dir();
    editor.update(cx, |editor, cx| match method {
        methods::WAVE_SHOW => {
            if let Some((start, end)) = pair(params, "view")? {
                editor.set_span(Span { start, end }, cx);
            }
            if params.get("selection").is_some() {
                editor.selection = pair(params, "selection")?;
                cx.notify();
            }
            match params.get("units").and_then(Value::as_str) {
                None => {}
                Some("seconds") => editor.units = Units::Seconds,
                Some("frames") => editor.units = Units::Frames,
                Some(other) => bail!("unknown units {other:?}: seconds or frames"),
            }
            let mut answer = state(editor);
            if let (Some(columns), Some(clip)) = (params.get("waveform").and_then(Value::as_u64), &editor.doc.clip) {
                let (columns, frames) = (columns.clamp(16, 8192) as usize, clip.sound.frames.len() as f64);
                answer["waveform"] = (0..clip.peaks.channels())
                    .map(|channel| clip.peaks.columns(&clip.sound, channel, 0.0, frames, columns).iter().map(|column| json!([column.low, column.high, column.rms])).collect::<Value>())
                    .collect();
            }
            Ok(answer)
        }
        methods::WAVE_EDIT => edit(editor, params, cx),
        methods::WAVE_PLAY => {
            if params.get("stop").and_then(Value::as_bool) == Some(true) {
                editor.stop(cx);
            } else {
                if let Some(looping) = params.get("loop").and_then(Value::as_bool) {
                    editor.looping = looping;
                }
                editor.play(number(params, "from"), cx);
            }
            Ok(json!({ "playing": editor.is_playing(), "cursor": editor.playhead_now(), "looping": editor.looping }))
        }
        methods::WAVE_EXPORT => export(editor, &content, params, cx),
        methods::WAVE_REIMPORT => {
            match params.get("from").and_then(Value::as_str) {
                Some(from) => editor.replace_source(&PathBuf::from(from), cx)?,
                None => editor.reimport_now(cx)?,
            }
            Ok(state(editor))
        }
        _ => bail!("unknown method {method}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::wave::{FadeCurve, LoudnessMode};

    #[test]
    fn an_edit_changes_only_what_it_names() {
        let mut edit = WaveEdit { trim_end: Some(4.0), ..Default::default() };
        edit.fade_in.curve = FadeCurve::Sigmoid;
        let params = json!({ "path": "a.wav", "trim_start": 1, "fade_in": { "seconds": 0.5 }, "normalize": { "mode": "lufs" }, "trim_end": null });
        let new = merged(&edit, params.as_object().unwrap()).unwrap();
        assert_eq!((new.trim_start, new.trim_end), (1.0, None));
        assert_eq!((new.fade_in.seconds, new.fade_in.curve), (0.5, FadeCurve::Sigmoid));
        let normalize = new.normalize.unwrap();
        assert_eq!((normalize.mode, normalize.target, normalize.max_gain), (LoudnessMode::Lufs, -16.0, 24.0));
        let off = merged(&new, json!({ "normalize": null }).as_object().unwrap()).unwrap();
        assert_eq!(off.normalize, None);
        assert!(merged(&edit, json!({ "normalize": { "mode": "loud" } }).as_object().unwrap()).is_err());
        assert!(merged(&edit, json!({ "trim_start": "x" }).as_object().unwrap()).is_err());
    }
}
