//! The weather control API (`weather.*`): the same operations as the Sky's Details,
//! the viewport's Preview Weather and the Weather Preset editor, for the CLI and agents
//! (`docs/weather.md`).
//!
//! - The level's weather is the Sky component: `weather.set` and
//!   `weather.set_value`/`release_value` change it with undo.
//! - Gameplay's weather (`"gameplay": true`, `weather.change`, `weather.strike`) is
//!   what a running game asks for: not saved in the level.
//! - Presets are files: `weather.preset.*` read and write `.oxweather` under Content.

use std::path::PathBuf;

use crate::brp::BrpClient;
use crate::control::{Step, client, read_component};
use crate::project::ProjectState;
use crate::session::Session;
use crate::undo::Edit;
use anyhow::{Context as _, Result, anyhow, bail};
use gpui::App;
use oxide_protocol::editor_control::methods;
use oxide_protocol::weather::{self as protocol, PresetRow, WeatherField, WeatherIcon, WeatherPreset};
use oxide_weather_core::{PRESET_EXTENSION, engine_preset, is_engine_preset};
use serde_json::{Value, json};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    if !method.starts_with("weather.") {
        return None;
    }
    Some(run(method, params.clone(), cx))
}

fn content_dir(cx: &App) -> Result<PathBuf> {
    ProjectState::global(cx).read(cx).current.as_ref().map(|open| open.content_dir()).context("no project is open")
}

fn ask(work: impl FnOnce() -> Result<Value> + Send + 'static) -> Step {
    Step::Offload { work: Box::new(work), after: None }
}

/// `rain`, `Light Rain`, `engine://weather/rain` or a Content path.
pub fn preset_path(name: &str) -> String {
    let name = name.trim();
    if is_engine_preset(name) || !name.contains('/') && !name.ends_with(PRESET_EXTENSION) {
        if let Some(preset) = engine_preset(name) {
            return oxide_weather_core::engine_preset_path(preset.icon);
        }
    }
    name.replace('\\', "/")
}

fn field_param(params: &Value) -> Result<WeatherField> {
    let name = params.get("field").and_then(Value::as_str).context("`field`: cloud_coverage, fog, rain, snow, dust, thunder, wind or gusts")?;
    WeatherField::parse(name).ok_or_else(|| anyhow!("unknown weather value {name:?}"))
}

fn gameplay(params: &Value) -> bool {
    params.get("gameplay").and_then(Value::as_bool).unwrap_or(false)
}

/// The Sky entity of the level.
fn sky_entity(client: &BrpClient) -> Result<u64> {
    let state = client.call(protocol::methods::STATE, None)?;
    state.get("sky").and_then(Value::as_u64).context("the level has no Sky: add one with entity.create kind=sky")
}

/// Writes fields of the Sky, as the inspector does, and records one undo step.
fn edit_sky(client: std::sync::Arc<BrpClient>, label: &'static str, fields: Vec<(String, Value)>) -> Step {
    Step::Offload {
        work: Box::new(move || {
            let entity = sky_entity(&client)?;
            let before = read_component(&client, entity, protocol::SKY)?;
            for (path, value) in fields {
                client.write_field(entity, protocol::SKY, &path, value)?;
            }
            let after = read_component(&client, entity, protocol::SKY)?;
            Ok(json!({ "entity": entity, "before": before, "after": after }))
        }),
        after: Some(Box::new(move |value: &Value, cx: &mut App| {
            let Some(entity) = value["entity"].as_u64() else { return };
            let edit = Edit {
                label: label.into(),
                entity,
                component: protocol::SKY.into(),
                path: String::new(),
                before: value["before"].clone(),
                after: value["after"].clone(),
            };
            Session::global(cx).update(cx, |session, cx| {
                session.undo.record(crate::undo::Command::Write(edit));
                session.refresh_details(cx);
                cx.notify();
            });
        })),
    }
}

/// The presets: the engine's first, then the project's `.oxweather` files.
pub fn list_presets(content: Option<&std::path::Path>) -> Vec<PresetRow> {
    let mut rows = protocol::engine_rows();
    if let Some(content) = content {
        let mut files = Vec::new();
        collect(content, content, &mut files);
        files.sort();
        for path in files {
            let Ok(text) = std::fs::read_to_string(content.join(&path)) else { continue };
            let Ok(preset) = WeatherPreset::from_ron(&text) else { continue };
            rows.push(PresetRow { path, name: preset.name, icon: preset.icon, engine: false });
        }
    }
    rows
}

fn collect(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(PRESET_EXTENSION))
            && let Ok(relative) = path.strip_prefix(root)
        {
            out.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// A preset by path: the engine's from code, the project's from its file.
pub fn read_preset(content: Option<&std::path::Path>, path: &str) -> Result<WeatherPreset> {
    let path = preset_path(path);
    if is_engine_preset(&path) {
        return engine_preset(&path).with_context(|| format!("no engine preset {path:?}"));
    }
    let content = content.context("no project is open")?;
    let text = std::fs::read_to_string(content.join(&path)).with_context(|| format!("cannot read {path}"))?;
    Ok(WeatherPreset::from_ron(&text)?)
}

/// Applies `{ "name", "icon", "cloud_coverage", …, "wind": [x, y], "wind_from_sky" }`.
fn patch_preset(preset: &mut WeatherPreset, patch: &Value) -> Result<()> {
    if let Some(name) = patch.get("name").and_then(Value::as_str) {
        preset.name = name.to_string();
    }
    if let Some(icon) = patch.get("icon") {
        preset.icon = serde_json::from_value::<WeatherIcon>(icon.clone())
            .ok()
            .or_else(|| icon.as_str().and_then(|s| engine_preset(s).map(|p| p.icon)))
            .context("`icon`: one of the thirteen engine presets (Rain, DustStorm, …)")?;
    }
    let mut values = preset.values(0.0);
    for field in WeatherField::ALL {
        if field == WeatherField::Wind {
            continue;
        }
        if let Some(v) = patch.get(field.name()) {
            values.set(field, v.as_f64().with_context(|| format!("`{}` must be a number", field.name()))? as f32);
        }
    }
    let from_sky = patch.get("wind_from_sky").and_then(Value::as_bool);
    match patch.get("wind") {
        Some(Value::Array(xy)) if xy.len() == 2 => {
            let x = xy[0].as_f64().context("wind x")? as f32;
            let y = xy[1].as_f64().context("wind y")? as f32;
            values.wind = [x, y];
            preset.wind_from_sky = from_sky.unwrap_or(false);
        }
        Some(Value::Number(speed)) => {
            values.set(WeatherField::Wind, speed.as_f64().unwrap_or(0.0) as f32);
        }
        Some(_) => bail!("`wind`: a speed in m/s, or [x, y]"),
        None => {}
    }
    if let Some(on) = from_sky {
        preset.wind_from_sky = on;
    }
    preset.set_values(&values);
    if !preset.wind_from_sky && patch.get("wind").is_some_and(Value::is_array) {
        preset.wind = (values.wind[0], values.wind[1]);
    }
    Ok(())
}

fn write_preset(content: &std::path::Path, path: &str, preset: &WeatherPreset) -> Result<String> {
    let mut path = path.trim().replace('\\', "/");
    if path.is_empty() || is_engine_preset(&path) {
        bail!("`path`: a Content path such as weather/monsoon.oxweather (engine presets are read-only: copy one with weather.preset.new)");
    }
    if !path.ends_with(&format!(".{PRESET_EXTENSION}")) {
        path.push_str(&format!(".{PRESET_EXTENSION}"));
    }
    let file = content.join(&path);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&file, preset.to_ron())?;
    Ok(path)
}

fn run(method: &str, params: Value, cx: &mut App) -> Result<Step> {
    match method {
        methods::WEATHER_PRESETS => {
            let content = content_dir(cx).ok();
            Ok(Step::Done(serde_json::to_value(list_presets(content.as_deref()))?))
        }
        methods::WEATHER_PRESET_GET => {
            let path = params.get("path").and_then(Value::as_str).context("`path`")?;
            let preset = read_preset(content_dir(cx).ok().as_deref(), path)?;
            Ok(Step::Done(json!({ "path": preset_path(path), "preset": preset, "values": preset.values(0.0) })))
        }
        methods::WEATHER_PRESET_SET => {
            let content = content_dir(cx)?;
            let path = params.get("path").and_then(Value::as_str).context("`path` of a project preset")?;
            let mut preset = read_preset(Some(&content), path)?;
            patch_preset(&mut preset, &params)?;
            let written = write_preset(&content, path, &preset)?;
            Ok(Step::Done(json!({ "path": written, "preset": preset })))
        }
        methods::WEATHER_PRESET_NEW => {
            let content = content_dir(cx)?;
            let path = params.get("path").and_then(Value::as_str).context("`path` under Content, such as weather/monsoon.oxweather")?;
            let mut preset = match params.get("from").and_then(Value::as_str) {
                Some(from) => read_preset(Some(&content), from)?,
                None => WeatherPreset::default(),
            };
            if content.join(path).exists() && !params.get("overwrite").and_then(Value::as_bool).unwrap_or(false) {
                bail!("{path} exists (pass \"overwrite\": true)");
            }
            patch_preset(&mut preset, &params)?;
            let written = write_preset(&content, path, &preset)?;
            Ok(Step::Done(json!({ "path": written, "preset": preset })))
        }
        methods::WEATHER_STATE => {
            let client = client(cx)?;
            let at = params.get("position").map(|position| json!({ "position": position }));
            Ok(ask(move || client.call(protocol::methods::STATE, at)))
        }
        methods::WEATHER_SET => {
            let client = client(cx)?;
            let mut fields = Vec::new();
            if let Some(preset) = params.get("preset").and_then(Value::as_str) {
                fields.push((".weather".to_string(), json!(preset_path(preset))));
            }
            for (key, path) in [
                ("transition", ".weather_transition"),
                ("wind_direction", ".wind_direction"),
                ("days_per_year", ".days_per_year"),
            ] {
                if let Some(v) = params.get(key) {
                    fields.push((path.into(), json!(v.as_f64().with_context(|| format!("`{key}` must be a number"))? as f32)));
                }
            }
            if let Some(forecast) = params.get("forecast") {
                let climate = forecast.as_str().unwrap_or("").trim();
                let climate = if !climate.is_empty() && !climate.contains('/') { format!("engine://climate/{}", climate.to_ascii_lowercase()) } else { climate.to_string() };
                fields.push((".forecast".into(), json!(climate)));
            }
            if let Some(seed) = params.get("seed") {
                fields.push((".weather_seed".into(), json!(seed.as_u64().context("`seed` must be a whole number")? as u32)));
            }
            if let Some(mode) = params.get("surface").and_then(Value::as_str) {
                let mode = match mode.to_ascii_lowercase().as_str() {
                    "manual" => "Manual",
                    "simulated" => "Simulated",
                    _ => bail!("`surface`: Simulated or Manual"),
                };
                fields.push((".surface.mode".into(), json!(mode)));
            }
            for key in ["wetness", "puddles", "snow_cover", "dust_cover", "wet_time", "dry_time", "snow_time", "melt_time"] {
                if let Some(v) = params.get(key) {
                    fields.push((format!(".surface.{key}"), json!(v.as_f64().with_context(|| format!("`{key}` must be a number"))? as f32)));
                }
            }
            if fields.is_empty() {
                bail!("nothing to set: preset, transition, wind_direction, forecast, seed, days_per_year, surface, wetness, puddles, snow_cover, dust_cover or the *_time rates");
            }
            Ok(edit_sky(client, "Set Weather", fields))
        }
        methods::WEATHER_SET_VALUE | methods::WEATHER_RELEASE_VALUE => {
            let client = client(cx)?;
            let field = field_param(&params)?;
            let release = method == methods::WEATHER_RELEASE_VALUE;
            let value = if release { None } else { Some(params.get("value").and_then(Value::as_f64).context("`value`: a number (the wind: its speed in m/s)")? as f32) };
            let direction = params.get("direction").and_then(Value::as_f64).map(|d| d as f32);
            if gameplay(&params) {
                let request = protocol::PinParams { field, value, direction };
                return Ok(ask(move || client.call(protocol::methods::PIN, Some(serde_json::to_value(request)?))));
            }
            let mut fields = vec![(format!(".overrides.{}.pinned", field.name()), json!(!release))];
            if let Some(value) = value {
                if field == WeatherField::Wind {
                    fields.push((".overrides.wind.speed".into(), json!(value.max(0.0))));
                    if let Some(direction) = direction {
                        fields.push((".overrides.wind.direction".into(), json!(direction)));
                    }
                } else {
                    fields.push((format!(".overrides.{}.value", field.name()), json!(value.clamp(0.0, 1.0))));
                }
            }
            Ok(edit_sky(client, if release { "Release Weather Value" } else { "Pin Weather Value" }, fields))
        }
        methods::WEATHER_CHANGE => {
            let client = client(cx)?;
            let request = protocol::ChangeParams {
                preset: params.get("preset").and_then(Value::as_str).filter(|p| !p.is_empty()).map(preset_path),
                transition: params.get("transition").and_then(Value::as_f64).map(|t| t as f32),
            };
            Ok(ask(move || client.call(protocol::methods::CHANGE, Some(serde_json::to_value(request)?))))
        }
        methods::WEATHER_STRIKE => {
            let client = client(cx)?;
            Ok(ask(move || client.call(protocol::methods::STRIKE, Some(params))))
        }
        methods::WEATHER_FORECAST => {
            let client = client(cx)?;
            Ok(ask(move || client.call(protocol::methods::FORECAST, Some(params))))
        }
        methods::WEATHER_PREVIEW => {
            let client = client(cx)?;
            let preset = params.get("preset").and_then(Value::as_str).filter(|p| !p.trim().is_empty()).map(preset_path);
            crate::panels::viewport::set_weather_preview(preset.clone(), cx);
            let request = protocol::PreviewParams { preset };
            Ok(ask(move || client.call(protocol::methods::PREVIEW, Some(serde_json::to_value(request)?))))
        }
        _ => bail!("unknown weather method {method:?}; see methods.list"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_presets_become_paths() {
        assert_eq!(preset_path("Rain"), "engine://weather/rain");
        assert_eq!(preset_path("dust storm"), "engine://weather/dust_storm");
        assert_eq!(preset_path("weather/monsoon.oxweather"), "weather/monsoon.oxweather");
    }

    #[test]
    fn presets_are_listed_patched_and_written() {
        let dir = std::env::temp_dir().join(format!("oxide-weather-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut preset = read_preset(None, "rain").unwrap();
        patch_preset(&mut preset, &json!({ "name": "Monsoon", "rain": 0.9, "wind": [12.0, 20.0], "icon": "Thunderstorm" })).unwrap();
        assert_eq!(preset.icon, WeatherIcon::Thunderstorm);
        assert!(!preset.wind_from_sky);
        assert_eq!(preset.wind, (12.0, 20.0));
        let path = write_preset(&dir, "weather/monsoon", &preset).unwrap();
        assert_eq!(path, "weather/monsoon.oxweather");
        let rows = list_presets(Some(&dir));
        assert_eq!(rows.len(), 14);
        assert_eq!(rows.last().unwrap().name, "Monsoon");
        assert_eq!(read_preset(Some(&dir), &path).unwrap(), preset);
        assert!(write_preset(&dir, "engine://weather/rain", &preset).is_err());
        assert!(patch_preset(&mut preset, &json!({ "wind": "west" })).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
