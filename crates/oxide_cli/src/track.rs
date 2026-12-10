//! `oxide track`: the offline analysis of music tracks (`oxide_beat`):
//! analyse again, show, correct by hand.

use std::path::PathBuf;

use anyhow::{Context, bail};
use oxide_project::Project;
use oxide_protocol::track::{TrackAnalysis, TrackAnalysisView, TrackEdit};

pub fn run(positional: &[String], project: Option<&str>, json: bool) -> anyhow::Result<()> {
    let usage = "usage: oxide track analyze|show|edit <track> [key=value ...] [--project <folder>]";
    let (Some(command), Some(track)) = (positional.first(), positional.get(1)) else { bail!(usage) };
    let (file, logical) = resolve(track, project)?;
    match command.as_str() {
        "analyze" | "analyse" => {
            let started = std::time::Instant::now();
            let refresh = oxide_beat::refresh(&file, true)?;
            println!("analysed in {:.1} s, written {}", started.elapsed().as_secs_f64(), refresh.sidecar.display());
            print(&logical, &refresh.analysis, json)
        }
        "show" => {
            let analysis = oxide_beat::refresh(&file, false)?.analysis;
            print(&logical, &analysis, json)
        }
        "edit" => {
            let mut object = serde_json::Map::new();
            object.insert("path".into(), logical.clone().into());
            for pair in &positional[2..] {
                let (key, value) = pair.split_once('=').with_context(|| format!("`{pair}`: expected key=value"))?;
                let value = serde_json::from_str(value).unwrap_or_else(|_| serde_json::Value::String(value.to_owned()));
                object.insert(key.to_owned(), value);
            }
            let edit: TrackEdit = serde_json::from_value(object.into()).context("invalid correction")?;
            let analysis = oxide_beat::edit(&file, &edit)?;
            print(&logical, &analysis, json)
        }
        _ => bail!(usage),
    }
}

/// A file as given, or a path in the Content of the project.
fn resolve(track: &str, project: Option<&str>) -> anyhow::Result<(PathBuf, String)> {
    let direct = PathBuf::from(track);
    if direct.is_file() {
        return Ok((direct, track.replace('\\', "/")));
    }
    let dir = project.map(PathBuf::from).unwrap_or(std::env::current_dir()?);
    let project = Project::discover(&dir)?;
    let file = project.content_dir().join(track);
    if !file.is_file() {
        bail!("{track}: no such track in {}", project.content_dir().display());
    }
    Ok((file, track.replace('\\', "/")))
}

fn print(path: &str, analysis: &TrackAnalysis, json: bool) -> anyhow::Result<()> {
    let view = TrackAnalysisView::new(path, analysis);
    if json {
        println!("{}", serde_json::to_string_pretty(&view)?);
        return Ok(());
    }
    let grid = view.grid;
    println!(
        "{path}: {:.2} s, {:.3} BPM, first beat {:.3} s, first downbeat {:.3} s (beat {}), {} bars",
        view.duration, grid.bpm, grid.first_beat, view.first_downbeat, grid.downbeat, view.bars
    );
    println!("confidence: tempo {:.2}, downbeat {:.2}{}", view.tempo_confidence, view.downbeat_confidence, if analysis.has_manual() { " · corrected by hand" } else { "" });
    for span in &view.sections {
        println!("  bar {:3}  {:>7} – {:>7}  {}", span.bar, clock(span.start), clock(span.end), span.kind.label());
    }
    Ok(())
}

fn clock(seconds: f64) -> String {
    format!("{}:{:05.2}", (seconds / 60.0).floor(), seconds % 60.0)
}
