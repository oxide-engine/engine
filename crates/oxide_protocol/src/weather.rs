//! The weather on the editor link and in the control API (`docs/weather.md`).
//!
//! The level's weather is the Sky component (`oxide_render::sky::Sky`: the preset path,
//! the overrides by value, the surface state), edited with the generic component
//! methods. This module adds what the component does not hold: the resolved weather,
//! what gameplay asked for (not saved), lightning, the forecast and the editor's
//! *Preview Weather*.

use serde::{Deserialize, Serialize};

pub use oxide_weather_core::{SurfaceState, WeatherField, WeatherIcon, WeatherPreset, WeatherValues};

pub mod methods {
    /// [`super::StateParams`]. Answers with [`super::WeatherState`].
    pub const STATE: &str = "oxide.weather.state";
    /// [`super::ChangeParams`]: gameplay changes the preset (not saved in the level).
    pub const CHANGE: &str = "oxide.weather.change";
    /// [`super::PinParams`]: gameplay pins or releases a value (not saved).
    pub const PIN: &str = "oxide.weather.pin";
    /// [`super::StrikeParams`]: lightning strikes now.
    pub const STRIKE: &str = "oxide.weather.strike";
    /// [`super::ForecastParams`]. Answers with [`super::ForecastReply`].
    pub const FORECAST: &str = "oxide.weather.forecast";
    /// [`super::PreviewParams`]: the editor's Preview Weather.
    pub const PREVIEW: &str = "oxide.weather.preview";
}

/// Type path of the Sky (BRP and scenes).
pub const SKY: &str = "oxide_render::sky::Sky";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StateParams {
    /// Where to ask for the weather ([`WeatherState::here`]); without it, at the camera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<[f32; 3]>,
}

/// The weather at a place: the level's with the zones that reach it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WeatherHere {
    pub position: [f32; 3],
    pub values: WeatherValues,
    pub surface: SurfaceState,
    /// A zone changes the weather here.
    pub zoned: bool,
}

/// The weather of the level now.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WeatherState {
    /// A Sky is in the level.
    pub active: bool,
    /// The Sky entity, when there is one.
    #[serde(default)]
    pub sky: Option<u64>,
    /// The preset the values are going to: `engine://weather/rain` or a Content path.
    pub preset: String,
    pub preset_name: String,
    /// 0–1 of the transition (1 = arrived).
    pub transition: f32,
    pub values: WeatherValues,
    pub surface: SurfaceState,
    /// The wind of this moment with its gust, m/s.
    pub wind_now: [f32; 2],
    pub gust: f32,
    /// Values pinned by the Sky and by gameplay (`rain`, `wind`, …).
    pub pinned_by_sky: Vec<String>,
    pub pinned_by_gameplay: Vec<String>,
    /// What gameplay asked for (`weather.change`), when anything.
    #[serde(default)]
    pub gameplay_preset: Option<String>,
    /// The editor's Preview Weather, when on.
    #[serde(default)]
    pub preview: Option<String>,
    /// Season (with a forecast) and air temperature, °C.
    #[serde(default)]
    pub season: Option<String>,
    pub temperature: f32,
    /// Seconds of the level's time.
    pub time: f64,
    /// The camera the weather is drawn around, and whether it is under cover.
    pub viewer: [f32; 3],
    /// The weather at the position asked for, zones included (the rest of this answer is
    /// the weather of the level).
    #[serde(default)]
    pub here: WeatherHere,
    /// How much open sky there is above the camera: 1 outdoors, 0 under a roof.
    #[serde(default)]
    pub open_sky: f32,
    /// Strikes of the last 30 seconds: `[x, y, z, seconds ago]`.
    #[serde(default)]
    pub strikes: Vec<[f32; 4]>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChangeParams {
    /// The preset; `None` gives the weather back to the Sky.
    #[serde(default)]
    pub preset: Option<String>,
    /// Seconds of the transition (default: the Sky's).
    #[serde(default)]
    pub transition: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PinParams {
    pub field: WeatherField,
    /// The value (the wind: its speed in m/s); `None` releases it.
    #[serde(default)]
    pub value: Option<f32>,
    /// For the wind: where it blows towards, degrees from +X towards +Y.
    #[serde(default)]
    pub direction: Option<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct StrikeParams {
    /// Where; without it, a random place near the camera.
    #[serde(default)]
    pub position: Option<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ForecastParams {
    /// How many hours ahead (default 24).
    #[serde(default)]
    pub hours: Option<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ForecastReply {
    /// The climate of the Sky; empty without a forecast.
    pub climate: String,
    pub stretches: Vec<ForecastStretch>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ForecastStretch {
    pub preset: String,
    /// Hours from now.
    pub from: f32,
    pub to: f32,
    pub season: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PreviewParams {
    /// The preset to show; `None` turns the preview off.
    #[serde(default)]
    pub preset: Option<String>,
}

/// A preset as the editor lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PresetRow {
    /// `engine://weather/rain` or a Content path.
    pub path: String,
    pub name: String,
    pub icon: WeatherIcon,
    pub engine: bool,
}

/// The engine's presets, as rows.
pub fn engine_rows() -> Vec<PresetRow> {
    oxide_weather_core::engine_presets()
        .into_iter()
        .map(|preset| PresetRow { path: oxide_weather_core::engine_preset_path(preset.icon), name: preset.name, icon: preset.icon, engine: true })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_read_with_defaults() {
        let pin: PinParams = serde_json::from_str(r#"{ "field": "rain", "value": 0.8 }"#).unwrap();
        assert_eq!(pin.field, WeatherField::Rain);
        assert_eq!(pin.value, Some(0.8));
        let release: PinParams = serde_json::from_str(r#"{ "field": "cloud_coverage" }"#).unwrap();
        assert_eq!(release.value, None);
        let change: ChangeParams = serde_json::from_str("{}").unwrap();
        assert_eq!(change.preset, None);
        assert_eq!(engine_rows().len(), 13);
        let state = WeatherState::default();
        let back: WeatherState = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(back, state);
    }
}
