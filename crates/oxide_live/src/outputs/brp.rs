//! BRP methods of the outputs (`oxide.live.outputs*`, `oxide.live.show`,
//! `oxide.live.spout.senders`), names and parameters in
//! `oxide_protocol::outputs`.

use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::window::{Monitor, PrimaryMonitor};
use oxide_protocol::outputs::{
    Calibrate, OUTPUTS_FILE, OutputAdd, OutputConfig, OutputRef, OutputRow, OutputScreenshot, OutputSet, OutputUndo, OutputWindow, OutputsOpen, OutputsState, Record, ShowMode, WarpEdit, merge_json, methods,
};
use oxide_platform::time::LocalTime;
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::Value;

use super::{Outputs, record, spout, warp};

pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::STATE, state)
        .with_method(methods::ADD, add)
        .with_method(methods::REMOVE, remove)
        .with_method(methods::SET, set)
        .with_method(methods::OPEN, open)
        .with_method(methods::CALIBRATE, calibrate)
        .with_method(methods::WARP, warp_edit)
        .with_method(methods::UNDO, undo)
        .with_method(methods::RECORD, record_method)
        .with_method(methods::SCREENSHOT, screenshot)
        .with_method(methods::SHOW, show)
        .with_method(methods::SPOUT_SENDERS, spout_senders)
}

fn now(world: &World) -> f64 {
    world.get_resource::<Time<Real>>().map_or(0.0, |t| t.elapsed_secs_f64())
}

/// Everything about the outputs now.
pub fn outputs_state(world: &mut World) -> OutputsState {
    let mut monitor_query = world.query::<(Entity, &Monitor, Has<PrimaryMonitor>)>();
    let mut list: Vec<(Entity, &Monitor, bool)> = monitor_query.iter(world).collect();
    list.sort_by_key(|(entity, ..)| *entity);
    let monitors = list
        .into_iter()
        .enumerate()
        .map(|(index, (_, m, primary))| oxide_protocol::outputs::MonitorRow {
            index: index as u32,
            name: m.name.clone().unwrap_or_else(|| format!("Monitor {}", index + 1)),
            width: m.physical_width,
            height: m.physical_height,
            x: m.physical_position.x,
            y: m.physical_position.y,
            refresh_hz: m.refresh_rate_millihertz.map_or(0.0, |mhz| mhz as f32 / 1000.0),
            primary,
        })
        .collect();
    let Some(outputs) = world.get_resource::<Outputs>() else { return OutputsState::default() };
    let rows = outputs
        .file
        .outputs
        .iter()
        .map(|config| {
            let live = outputs.live.get(&config.name);
            OutputRow {
                config: config.clone(),
                open: live.is_some_and(|l| l.is_open()),
                size: live.map_or([0, 0], |l| l.window_size.to_array()),
                monitor: live.and_then(|l| l.monitor.clone()).filter(|_| live.is_some_and(|l| l.is_open())),
                picture: live.map_or([0, 0], |l| l.picture_size.to_array()),
                showing: live.map(|l| l.showing.clone()).unwrap_or_default(),
                error: live.and_then(|l| l.error.clone().or_else(|| l.recorder.as_ref().and_then(|r| r.error()))),
                spout_fps: live.and_then(|l| l.spout.as_ref()).map_or(0.0, |s| s.fps()),
                recording: live.and_then(|l| l.recorder.as_ref()).map(|r| r.row()),
                last_recording: live.and_then(|l| l.last_recording.clone()),
            }
        })
        .collect();
    OutputsState {
        outputs: rows,
        monitors,
        open: outputs.open,
        show: outputs.show,
        calibrating: outputs.calibrating.clone(),
        can_undo: outputs.can_undo(),
        can_redo: outputs.can_redo(),
        file: outputs.path().map(|_| OUTPUTS_FILE.to_owned()),
        recordings: outputs.recordings_dir().map(|d| d.display().to_string()),
        error: outputs.error.clone(),
    }
}

fn answer(world: &mut World) -> BrpResult {
    serde_json::to_value(outputs_state(world)).map_err(|err| internal_error(err.to_string()))
}

fn outputs_mut(world: &mut World) -> Result<Mut<'_, Outputs>, bevy::remote::BrpError> {
    world.get_resource_mut::<Outputs>().ok_or_else(|| internal_error("the game has no outputs"))
}

fn state(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    answer(world)
}

fn add(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: OutputAdd = params.map(serde_json::from_value).transpose().map_err(|e| invalid_params(e.to_string()))?.unwrap_or_default();
    let t = now(world);
    let mut outputs = outputs_mut(world)?;
    let mut config = match &request.copy_of {
        Some(name) => outputs.get(name).cloned().ok_or_else(|| invalid_params(format!("no output {name:?}")))?,
        None => OutputConfig::default(),
    };
    let base = request.name.clone().unwrap_or_else(|| if request.copy_of.is_some() { config.name.clone() } else { format!("Output {}", outputs.file.outputs.len() + 1) });
    config.name = outputs.free_name(&base);
    if request.copy_of.is_some() && !config.spout.trim().is_empty() {
        config.spout = config.name.clone();
    }
    // A new window steps aside from the last one, so both are visible.
    if request.copy_of.is_none()
        && let OutputWindow::Window { x, y, .. } = &mut config.window
    {
        let step = outputs.file.outputs.len() as i32 * 40;
        *x += step;
        *y += step;
    }
    outputs.checkpoint();
    info!("output {:?} added", config.name);
    outputs.file.outputs.push(config);
    outputs.changed(t);
    answer(world)
}

fn remove(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: OutputRef = parse_params(params)?;
    let t = now(world);
    let mut outputs = outputs_mut(world)?;
    let index = outputs.file.outputs.iter().position(|o| o.name == request.output).ok_or_else(|| invalid_params(format!("no output {:?}", request.output)))?;
    outputs.checkpoint();
    outputs.file.outputs.remove(index);
    if outputs.calibrating.as_deref() == Some(request.output.as_str()) {
        outputs.calibrating = None;
    }
    outputs.changed(t);
    answer(world)
}

fn set(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: OutputSet = parse_params(params)?;
    let t = now(world);
    let mut outputs = outputs_mut(world)?;
    let current = outputs.get(&request.output).cloned().ok_or_else(|| invalid_params(format!("no output {:?}", request.output)))?;
    let mut value = serde_json::to_value(&current).map_err(|e| internal_error(e.to_string()))?;
    merge_json(&mut value, &request.changes);
    let mut changed: OutputConfig = serde_json::from_value(value).map_err(|e| invalid_params(format!("changes: {e}")))?;
    changed.name = changed.name.trim().to_owned();
    if changed.name.is_empty() {
        return Err(invalid_params("an output needs a name"));
    }
    if changed.name != current.name && outputs.get(&changed.name).is_some() {
        return Err(invalid_params(format!("there is already an output {:?}", changed.name)));
    }
    if changed.warp.grid != current.warp.grid {
        // A new grid size keeps the bend.
        let mut warp = current.warp.clone();
        warp::resize_grid(&mut warp, changed.warp.grid);
        if changed.warp.points == current.warp.points {
            changed.warp.points = warp.points;
        }
        changed.warp.grid = warp.grid;
    }
    if changed == current {
        outputs.live_edit = request.live && outputs.live_edit;
        return answer(world);
    }
    // A drag is one undo step: only its first change saves the state before.
    if !outputs.live_edit {
        outputs.checkpoint();
    }
    outputs.live_edit = request.live;
    let name = changed.name.clone();
    if let Some(slot) = outputs.get_mut(&current.name) {
        *slot = changed;
    }
    outputs.renamed(&current.name, &name);
    outputs.changed(t);
    answer(world)
}

fn open(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: OutputsOpen = parse_params(params)?;
    outputs_mut(world)?.set_open(request.open);
    answer(world)
}

fn calibrate(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: Calibrate = params.map(serde_json::from_value).transpose().map_err(|e| invalid_params(e.to_string()))?.unwrap_or_default();
    let mut outputs = outputs_mut(world)?;
    if let Some(name) = &request.output {
        if outputs.get(name).is_none() {
            return Err(invalid_params(format!("no output {name:?}")));
        }
        if outputs.show {
            return Err(invalid_params("not in show mode: stop the show to calibrate"));
        }
        // The handles are on the window: open it.
        if !outputs.open {
            outputs.set_open(true);
        }
    }
    outputs.calibrating = request.output;
    outputs.selected = None;
    answer(world)
}

fn warp_edit(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: WarpEdit = parse_params(params)?;
    let t = now(world);
    let mut outputs = outputs_mut(world)?;
    let mut config = outputs.get(&request.output).cloned().ok_or_else(|| invalid_params(format!("no output {:?}", request.output)))?;
    let to = bevy::math::Vec2::new(request.x, request.y);
    if let Some(corner) = request.corner {
        if corner > 3 {
            return Err(invalid_params("`corner`: 0 top left, 1 top right, 2 bottom right, 3 bottom left"));
        }
        let at = bevy::math::Vec2::from_array(config.warp.corners[corner as usize]);
        warp::move_handle(&mut config.warp, warp::Handle::Corner(corner), if request.relative { at + to } else { to });
    } else if let Some([column, row]) = request.point {
        let [columns, rows] = warp::clamp_grid(config.warp.grid);
        if column >= columns || row >= rows {
            return Err(invalid_params(format!("`point`: the grid is {columns} × {rows}")));
        }
        let at = bevy::math::Vec2::from_array(warp::points(&config.warp)[(row * columns + column) as usize]);
        warp::set_point(&mut config.warp, column, row, if request.relative { at + to } else { to });
    } else if let Some(grid) = request.grid {
        warp::resize_grid(&mut config.warp, grid);
    } else if let Some(reset) = request.reset.as_deref() {
        let default = oxide_protocol::outputs::Warp::default();
        match reset {
            "corners" => config.warp.corners = default.corners,
            "grid" => config.warp.points.clear(),
            "all" => config.warp = default,
            other => return Err(invalid_params(format!("`reset`: corners, grid or all, not {other:?}"))),
        }
    } else {
        return Err(invalid_params("one of `corner`, `point`, `grid`, `reset`"));
    }
    if outputs.get(&request.output) != Some(&config) {
        outputs.checkpoint();
        if let Some(slot) = outputs.get_mut(&request.output) {
            *slot = config;
        }
        outputs.changed(t);
    }
    answer(world)
}

fn undo(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: OutputUndo = params.map(serde_json::from_value).transpose().map_err(|e| invalid_params(e.to_string()))?.unwrap_or_default();
    let t = now(world);
    let mut outputs = outputs_mut(world)?;
    if !outputs.undo(request.redo, t) {
        return Err(invalid_params(if request.redo { "nothing to redo" } else { "nothing to undo" }));
    }
    answer(world)
}

fn screenshot(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    use bevy::render::view::screenshot::{Screenshot, save_to_disk};
    let request: OutputScreenshot = parse_params(params)?;
    let outputs = world.get_resource::<Outputs>().ok_or_else(|| internal_error("no Live outputs"))?;
    let live = outputs.live.get(&request.output).ok_or_else(|| invalid_params(format!("no output {:?}", request.output)))?;
    let window = live.window.filter(|_| live.is_open()).ok_or_else(|| invalid_params(format!("{:?} has no window open", request.output)))?;
    let path = std::path::PathBuf::from(request.path.trim());
    if path.as_os_str().is_empty() {
        return Err(invalid_params("`path`: the PNG to write"));
    }
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| internal_error(e.to_string()))?;
    }
    world.spawn(Screenshot::window(window)).observe(save_to_disk(path.clone()));
    Ok(serde_json::json!({ "path": path.display().to_string() }))
}

fn record_method(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: Record = parse_params(params)?;
    let t = now(world);
    let mut outputs = outputs_mut(world)?;
    if outputs.get(&request.output).is_none() {
        return Err(invalid_params(format!("no output {:?}", request.output)));
    }
    let dir = outputs.recordings_dir();
    let live = outputs.live.entry(request.output.clone()).or_default();
    if request.record {
        if live.recorder.is_some() {
            return Err(invalid_params(format!("{:?} is already recording", request.output)));
        }
        let path = match request.path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(path) => std::path::PathBuf::from(path),
            None => {
                let dir = dir.ok_or_else(|| invalid_params("the project is not known: give a `path`"))?;
                dir.join(recording_name(&request.output, &stamp()))
            }
        };
        let recorder = record::Recorder::start(&path, t).map_err(internal_error)?;
        info!("recording {:?} to {}", request.output, recorder.path().display());
        live.recorder = Some(recorder);
    } else {
        let Some(recorder) = live.recorder.take() else {
            return Err(invalid_params(format!("{:?} is not recording", request.output)));
        };
        let error = recorder.error();
        let written = recorder.finish();
        if let Some(path) = &written {
            info!("recording saved to {path}");
        }
        live.last_recording = written;
        if let Some(error) = error {
            return Err(internal_error(format!("recording failed: {error}")));
        }
    }
    answer(world)
}

/// A file name that every system accepts, from an output name.
fn recording_name(output: &str, stamp: &str) -> String {
    let clean: String = output.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    format!("{} {stamp}.mp4", clean.trim())
}

/// Local date and time for file names, `2026-12-08 21-04-55`.
fn stamp() -> String {
    let t = LocalTime::now();
    format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second)
}

fn show(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: ShowMode = parse_params(params)?;
    outputs_mut(world)?.set_show(request.show);
    info!("show mode {}", if request.show { "on" } else { "off" });
    answer(world)
}

fn spout_senders(In(_): In<Option<Value>>, _world: &mut World) -> BrpResult {
    serde_json::to_value(spout::senders().map_err(internal_error)?).map_err(|err| internal_error(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn world() -> World {
        let mut world = World::new();
        world.init_resource::<Outputs>();
        world
    }

    fn call(world: &mut World, f: fn(In<Option<Value>>, &mut World) -> BrpResult, params: Value) -> Result<OutputsState, String> {
        f(In(Some(params)), world).map(|v| serde_json::from_value(v).unwrap()).map_err(|e| e.message)
    }

    #[test]
    fn recordings_have_safe_names() {
        assert_eq!(recording_name("Left: wall/1", "2026-12-08 21-00-00"), "Left_ wall_1 2026-12-08 21-00-00.mp4");
    }

    #[test]
    fn add_set_warp_undo() {
        let mut world = world();
        let state = call(&mut world, add, json!({})).unwrap();
        assert_eq!(state.outputs[0].config.name, "Output 1");
        let state = call(&mut world, add, json!({ "copy_of": "Output 1" })).unwrap();
        assert_eq!(state.outputs[1].config.name, "Output 2");
        let state = call(&mut world, set, json!({ "output": "Output 2", "changes": { "name": "Right", "blend": { "left": 0.2 } } })).unwrap();
        assert_eq!(state.outputs[1].config.name, "Right");
        assert_eq!(state.outputs[1].config.blend.left, 0.2);
        assert!(call(&mut world, set, json!({ "output": "Right", "changes": { "name": "Output 1" } })).is_err());
        let state = call(&mut world, warp_edit, json!({ "output": "Right", "corner": 1, "x": 0.9, "y": 0.1 })).unwrap();
        assert_eq!(state.outputs[1].config.warp.corners[1], [0.9, 0.1]);
        let state = call(&mut world, warp_edit, json!({ "output": "Right", "grid": [3, 3] })).unwrap();
        assert_eq!(state.outputs[1].config.warp.grid, [3, 3]);
        let state = call(&mut world, warp_edit, json!({ "output": "Right", "point": [1, 1], "x": 0.02, "y": 0.0, "relative": true })).unwrap();
        assert!((state.outputs[1].config.warp.points[4][0] - 0.52).abs() < 1e-5);
        let state = call(&mut world, undo, json!({})).unwrap();
        assert!(state.outputs[1].config.warp.points.is_empty());
        let state = call(&mut world, remove, json!({ "output": "Right" })).unwrap();
        assert_eq!(state.outputs.len(), 1);
        assert!(call(&mut world, calibrate, json!({ "output": "Nope" })).is_err());
        let state = call(&mut world, calibrate, json!({ "output": "Output 1" })).unwrap();
        assert!(state.open);
        assert_eq!(state.calibrating.as_deref(), Some("Output 1"));
        let state = call(&mut world, show, json!({ "show": true })).unwrap();
        assert!(state.show && state.calibrating.is_none());
    }
}
