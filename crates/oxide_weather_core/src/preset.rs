//! Weather presets: `.oxweather` files and the thirteen presets of the engine.

use serde::{Deserialize, Serialize};

use crate::values::WeatherValues;

/// The engine's presets are referred to as `engine://weather/<id>`; a project preset is
/// a path under `Content`, such as `weather/monsoon.oxweather`.
pub const ENGINE_PREFIX: &str = "engine://weather/";

/// The icon of a preset: one per engine preset. A project preset picks one of them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub enum WeatherIcon {
    Clear,
    #[default]
    PartlyCloudy,
    Cloudy,
    Overcast,
    Foggy,
    LightRain,
    Rain,
    Thunderstorm,
    LightSnow,
    Snow,
    Blizzard,
    Dust,
    DustStorm,
}

impl WeatherIcon {
    pub const ALL: [WeatherIcon; 13] = [
        Self::Clear,
        Self::PartlyCloudy,
        Self::Cloudy,
        Self::Overcast,
        Self::Foggy,
        Self::LightRain,
        Self::Rain,
        Self::Thunderstorm,
        Self::LightSnow,
        Self::Snow,
        Self::Blizzard,
        Self::Dust,
        Self::DustStorm,
    ];

    /// The id of the engine preset with this icon, and the stem of the icon file.
    pub fn id(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::PartlyCloudy => "partly_cloudy",
            Self::Cloudy => "cloudy",
            Self::Overcast => "overcast",
            Self::Foggy => "foggy",
            Self::LightRain => "light_rain",
            Self::Rain => "rain",
            Self::Thunderstorm => "thunderstorm",
            Self::LightSnow => "light_snow",
            Self::Snow => "snow",
            Self::Blizzard => "blizzard",
            Self::Dust => "dust",
            Self::DustStorm => "dust_storm",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Clear => "Clear",
            Self::PartlyCloudy => "Partly Cloudy",
            Self::Cloudy => "Cloudy",
            Self::Overcast => "Overcast",
            Self::Foggy => "Foggy",
            Self::LightRain => "Light Rain",
            Self::Rain => "Rain",
            Self::Thunderstorm => "Thunderstorm",
            Self::LightSnow => "Light Snow",
            Self::Snow => "Snow",
            Self::Blizzard => "Blizzard",
            Self::Dust => "Dust",
            Self::DustStorm => "Dust Storm",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|icon| icon.id() == id)
    }
}

/// A weather preset: a name, an icon and one number per weather value.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherPreset {
    pub name: String,
    pub icon: WeatherIcon,
    pub cloud_coverage: f32,
    pub fog: f32,
    pub rain: f32,
    pub snow: f32,
    pub dust: f32,
    pub thunder: f32,
    /// The wind in m/s, `(x, y)` (X forward, Y right).
    pub wind: (f32, f32),
    /// Only the speed of `wind` counts; the direction is the Sky's `wind_direction`, so
    /// a level decides where its wind comes from. True for the engine's presets.
    pub wind_from_sky: bool,
    pub gusts: f32,
}

impl Default for WeatherPreset {
    fn default() -> Self {
        Self {
            name: "New Weather".into(),
            icon: WeatherIcon::PartlyCloudy,
            cloud_coverage: 0.3,
            fog: 0.0,
            rain: 0.0,
            snow: 0.0,
            dust: 0.0,
            thunder: 0.0,
            wind: (3.0, 0.0),
            wind_from_sky: true,
            gusts: 0.2,
        }
    }
}

/// A `.oxweather` that could not be read.
#[derive(Debug)]
pub struct PresetError(pub String);

impl std::fmt::Display for PresetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PresetError {}

impl WeatherPreset {
    /// The values of the preset; `sky_wind_direction` (degrees from +X towards +Y) turns
    /// the wind of a preset that takes its direction from the Sky.
    pub fn values(&self, sky_wind_direction: f32) -> WeatherValues {
        let wind = if self.wind_from_sky {
            let speed = (self.wind.0 * self.wind.0 + self.wind.1 * self.wind.1).sqrt();
            let (sin, cos) = sky_wind_direction.to_radians().sin_cos();
            [cos * speed, sin * speed]
        } else {
            [self.wind.0, self.wind.1]
        };
        WeatherValues {
            cloud_coverage: self.cloud_coverage,
            fog: self.fog,
            rain: self.rain,
            snow: self.snow,
            dust: self.dust,
            thunder: self.thunder,
            wind,
            gusts: self.gusts,
        }
        .clamped()
    }

    /// Writes the values back into the preset (the preset editor, `weather.preset.set`).
    pub fn set_values(&mut self, values: &WeatherValues) {
        self.cloud_coverage = values.cloud_coverage;
        self.fog = values.fog;
        self.rain = values.rain;
        self.snow = values.snow;
        self.dust = values.dust;
        self.thunder = values.thunder;
        self.gusts = values.gusts;
        if self.wind_from_sky {
            self.wind = (values.wind_speed(), 0.0);
        } else {
            self.wind = (values.wind[0], values.wind[1]);
        }
    }

    /// Reads a `.oxweather`.
    pub fn from_ron(text: &str) -> Result<Self, PresetError> {
        ron::from_str::<Self>(text).map_err(|error| PresetError(format!("weather preset: {error}")))
    }

    /// Writes a `.oxweather`.
    pub fn to_ron(&self) -> String {
        let config = ron::ser::PrettyConfig::new().struct_names(false);
        ron::ser::to_string_pretty(self, config).unwrap_or_default()
    }
}

/// The path of an engine preset (`engine://weather/rain`).
pub fn engine_preset_path(icon: WeatherIcon) -> String {
    format!("{ENGINE_PREFIX}{}", icon.id())
}

pub fn is_engine_preset(path: &str) -> bool {
    path.starts_with(ENGINE_PREFIX)
}

/// The thirteen presets of the engine. Starting points, tuned on the Showcase level.
pub fn engine_presets() -> Vec<WeatherPreset> {
    WeatherIcon::ALL.into_iter().map(engine_preset_of).collect()
}

/// An engine preset by its path or its id (`engine://weather/rain`, `rain`, `Rain`).
pub fn engine_preset(path: &str) -> Option<WeatherPreset> {
    let id = path.strip_prefix(ENGINE_PREFIX).unwrap_or(path).trim().to_ascii_lowercase().replace([' ', '-'], "_");
    WeatherIcon::from_id(&id).map(engine_preset_of)
}

fn engine_preset_of(icon: WeatherIcon) -> WeatherPreset {
    // Clouds, fog, rain, snow, dust, thunder, wind speed (m/s), gusts.
    let (cloud_coverage, fog, rain, snow, dust, thunder, wind, gusts) = match icon {
        WeatherIcon::Clear => (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 0.1),
        WeatherIcon::PartlyCloudy => (0.3, 0.0, 0.0, 0.0, 0.0, 0.0, 3.0, 0.2),
        WeatherIcon::Cloudy => (0.55, 0.0, 0.0, 0.0, 0.0, 0.0, 4.0, 0.2),
        WeatherIcon::Overcast => (0.92, 0.07, 0.0, 0.0, 0.0, 0.0, 5.0, 0.3),
        WeatherIcon::Foggy => (0.6, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0),
        WeatherIcon::LightRain => (0.85, 0.1, 0.25, 0.0, 0.0, 0.0, 5.0, 0.3),
        WeatherIcon::Rain => (0.95, 0.2, 0.6, 0.0, 0.0, 0.0, 8.0, 0.4),
        WeatherIcon::Thunderstorm => (1.0, 0.25, 1.0, 0.0, 0.0, 0.8, 16.0, 0.8),
        WeatherIcon::LightSnow => (0.8, 0.15, 0.0, 0.25, 0.0, 0.0, 3.0, 0.2),
        WeatherIcon::Snow => (0.9, 0.3, 0.0, 0.6, 0.0, 0.0, 5.0, 0.3),
        WeatherIcon::Blizzard => (1.0, 0.7, 0.0, 1.0, 0.0, 0.0, 20.0, 0.9),
        WeatherIcon::Dust => (0.2, 0.1, 0.0, 0.0, 0.4, 0.0, 9.0, 0.5),
        WeatherIcon::DustStorm => (0.3, 0.3, 0.0, 0.0, 1.0, 0.0, 22.0, 0.8),
    };
    WeatherPreset {
        name: icon.label().into(),
        icon,
        cloud_coverage,
        fog,
        rain,
        snow,
        dust,
        thunder,
        wind: (wind, 0.0),
        wind_from_sky: true,
        gusts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_engine_preset_is_valid_and_round_trips() {
        let presets = engine_presets();
        assert_eq!(presets.len(), 13);
        for preset in presets {
            let values = preset.values(0.0);
            assert_eq!(values, values.clamped(), "{}", preset.name);
            let back = WeatherPreset::from_ron(&preset.to_ron()).unwrap();
            assert_eq!(back, preset);
            assert_eq!(engine_preset(&engine_preset_path(preset.icon)), Some(preset.clone()));
        }
        assert!(engine_preset("Thunderstorm").is_some());
        assert!(engine_preset("engine://weather/hail").is_none());
    }

    #[test]
    fn a_preset_written_by_hand_reads_with_defaults() {
        let text = r#"(
            name: "Monsoon",
            icon: Rain,
            cloud_coverage: 1.0,
            fog: 0.3,
            rain: 0.9,
            wind: (12.0, 20.0),
            gusts: 0.5,
            thunder: 0.2,
        )"#;
        let preset = WeatherPreset::from_ron(text).unwrap();
        assert_eq!(preset.snow, 0.0);
        assert!(preset.wind_from_sky, "the default takes the direction from the Sky");
        let own = WeatherPreset { wind_from_sky: false, ..preset.clone() };
        assert_eq!(own.values(90.0).wind, [12.0, 20.0]);
        let from_sky = preset.values(90.0);
        assert!(from_sky.wind[0].abs() < 1e-4 && (from_sky.wind[1] - (544.0f32).sqrt()).abs() < 1e-3);
        assert!(WeatherPreset::from_ron("(rain: \"a lot\")").is_err());
    }

    #[test]
    fn set_values_writes_back() {
        let mut preset = engine_preset("rain").unwrap();
        let mut values = preset.values(45.0);
        values.rain = 0.1;
        values.set(crate::WeatherField::Wind, 2.0);
        preset.set_values(&values);
        assert_eq!(preset.rain, 0.1);
        assert!((preset.wind.0 - 2.0).abs() < 1e-5);
    }
}
