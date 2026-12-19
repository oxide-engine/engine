//! The weather values and the overrides by value.

use serde::{Deserialize, Serialize};

/// The weather at one moment: every number the rest of the engine reads.
#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherValues {
    /// Fraction of cloudy sky, 0–1.
    pub cloud_coverage: f32,
    /// Extra height fog, 0–1 (1 is a thick fog).
    pub fog: f32,
    /// 0.25 drizzle, 0.6 steady rain, 1 downpour.
    pub rain: f32,
    /// 0.25 flurries, 1 heavy snowfall.
    pub snow: f32,
    /// Sand and dust in the air, 0–1.
    pub dust: f32,
    /// How often lightning strikes, 0–1.
    pub thunder: f32,
    /// The steady wind on the ground, m/s, `[x, y]` (X forward, Y right): direction and
    /// speed in one value, so a transition never turns the long way round.
    pub wind: [f32; 2],
    /// How much the wind speed swings around its mean, 0–1.
    pub gusts: f32,
}

/// One weather value, by name (the overrides, the control API, the Live binds).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherField {
    CloudCoverage,
    Fog,
    Rain,
    Snow,
    Dust,
    Thunder,
    Wind,
    Gusts,
}

impl WeatherField {
    pub const ALL: [WeatherField; 8] = [
        Self::CloudCoverage,
        Self::Fog,
        Self::Rain,
        Self::Snow,
        Self::Dust,
        Self::Thunder,
        Self::Wind,
        Self::Gusts,
    ];

    /// The name in files and in the control API.
    pub fn name(self) -> &'static str {
        match self {
            Self::CloudCoverage => "cloud_coverage",
            Self::Fog => "fog",
            Self::Rain => "rain",
            Self::Snow => "snow",
            Self::Dust => "dust",
            Self::Thunder => "thunder",
            Self::Wind => "wind",
            Self::Gusts => "gusts",
        }
    }

    /// The name shown to people.
    pub fn label(self) -> &'static str {
        match self {
            Self::CloudCoverage => "Cloud Coverage",
            Self::Fog => "Fog",
            Self::Rain => "Rain",
            Self::Snow => "Snow",
            Self::Dust => "Dust",
            Self::Thunder => "Thunder",
            Self::Wind => "Wind",
            Self::Gusts => "Gusts",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        Self::ALL.into_iter().find(|field| field.name() == name || (name == "clouds" && *field == Self::CloudCoverage))
    }
}

impl WeatherValues {
    /// Every value from `self` towards `to` by `t` (0–1). The wind is interpolated as a
    /// vector: from east to west it passes through calm, not round the compass.
    pub fn lerp(self, to: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self {
            cloud_coverage: mix(self.cloud_coverage, to.cloud_coverage),
            fog: mix(self.fog, to.fog),
            rain: mix(self.rain, to.rain),
            snow: mix(self.snow, to.snow),
            dust: mix(self.dust, to.dust),
            thunder: mix(self.thunder, to.thunder),
            wind: [mix(self.wind[0], to.wind[0]), mix(self.wind[1], to.wind[1])],
            gusts: mix(self.gusts, to.gusts),
        }
    }

    /// The speed of the steady wind, m/s.
    pub fn wind_speed(&self) -> f32 {
        (self.wind[0] * self.wind[0] + self.wind[1] * self.wind[1]).sqrt()
    }

    /// Where the wind blows towards, in degrees from +X towards +Y (0 with no wind).
    pub fn wind_direction_degrees(&self) -> f32 {
        if self.wind_speed() < 1e-6 { 0.0 } else { self.wind[1].atan2(self.wind[0]).to_degrees().rem_euclid(360.0) }
    }

    /// A scalar value (the wind gives its speed).
    pub fn get(&self, field: WeatherField) -> f32 {
        match field {
            WeatherField::CloudCoverage => self.cloud_coverage,
            WeatherField::Fog => self.fog,
            WeatherField::Rain => self.rain,
            WeatherField::Snow => self.snow,
            WeatherField::Dust => self.dust,
            WeatherField::Thunder => self.thunder,
            WeatherField::Wind => self.wind_speed(),
            WeatherField::Gusts => self.gusts,
        }
    }

    /// Writes a scalar value; the wind keeps its direction and takes the speed.
    pub fn set(&mut self, field: WeatherField, value: f32) {
        let unit = value.clamp(0.0, 1.0);
        match field {
            WeatherField::CloudCoverage => self.cloud_coverage = unit,
            WeatherField::Fog => self.fog = unit,
            WeatherField::Rain => self.rain = unit,
            WeatherField::Snow => self.snow = unit,
            WeatherField::Dust => self.dust = unit,
            WeatherField::Thunder => self.thunder = unit,
            WeatherField::Gusts => self.gusts = unit,
            WeatherField::Wind => {
                let speed = value.max(0.0);
                let current = self.wind_speed();
                self.wind = if current > 1e-6 {
                    [self.wind[0] / current * speed, self.wind[1] / current * speed]
                } else {
                    [speed, 0.0]
                };
            }
        }
    }

    /// Values outside their ranges brought back in (files written by hand).
    pub fn clamped(mut self) -> Self {
        for field in WeatherField::ALL {
            if field != WeatherField::Wind {
                let value = self.get(field);
                self.set(field, if value.is_finite() { value } else { 0.0 });
            }
        }
        if !self.wind.iter().all(|c| c.is_finite()) {
            self.wind = [0.0, 0.0];
        }
        self
    }

    /// Whether anything falls or flies in the air (rain, snow or dust).
    pub fn has_precipitation(&self) -> bool {
        self.rain > 0.001 || self.snow > 0.001 || self.dust > 0.001
    }
}

/// Values pinned by hand whatever the preset says ("this preset, but no wind").
#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WeatherOverrides {
    pub cloud_coverage: Option<f32>,
    pub fog: Option<f32>,
    pub rain: Option<f32>,
    pub snow: Option<f32>,
    pub dust: Option<f32>,
    pub thunder: Option<f32>,
    /// The whole wind vector, m/s.
    pub wind: Option<[f32; 2]>,
    pub gusts: Option<f32>,
}

impl WeatherOverrides {
    /// The values with the pinned ones on top.
    pub fn apply(&self, mut values: WeatherValues) -> WeatherValues {
        let pairs = [
            (self.cloud_coverage, WeatherField::CloudCoverage),
            (self.fog, WeatherField::Fog),
            (self.rain, WeatherField::Rain),
            (self.snow, WeatherField::Snow),
            (self.dust, WeatherField::Dust),
            (self.thunder, WeatherField::Thunder),
            (self.gusts, WeatherField::Gusts),
        ];
        for (value, field) in pairs {
            if let Some(value) = value {
                values.set(field, value);
            }
        }
        if let Some(wind) = self.wind {
            values.wind = wind;
        }
        values
    }

    /// Whether a value is pinned.
    pub fn is_pinned(&self, field: WeatherField) -> bool {
        match field {
            WeatherField::CloudCoverage => self.cloud_coverage.is_some(),
            WeatherField::Fog => self.fog.is_some(),
            WeatherField::Rain => self.rain.is_some(),
            WeatherField::Snow => self.snow.is_some(),
            WeatherField::Dust => self.dust.is_some(),
            WeatherField::Thunder => self.thunder.is_some(),
            WeatherField::Wind => self.wind.is_some(),
            WeatherField::Gusts => self.gusts.is_some(),
        }
    }

    /// Pins a scalar value (the wind: its speed, along `direction` in degrees).
    pub fn pin(&mut self, field: WeatherField, value: f32, wind_direction_degrees: f32) {
        let value = Some(value);
        match field {
            WeatherField::CloudCoverage => self.cloud_coverage = value,
            WeatherField::Fog => self.fog = value,
            WeatherField::Rain => self.rain = value,
            WeatherField::Snow => self.snow = value,
            WeatherField::Dust => self.dust = value,
            WeatherField::Thunder => self.thunder = value,
            WeatherField::Gusts => self.gusts = value,
            WeatherField::Wind => {
                let (sin, cos) = wind_direction_degrees.to_radians().sin_cos();
                let speed = value.unwrap_or(0.0).max(0.0);
                self.wind = Some([cos * speed, sin * speed]);
            }
        }
    }

    /// Releases a value: the preset decides it again.
    pub fn release(&mut self, field: WeatherField) {
        match field {
            WeatherField::CloudCoverage => self.cloud_coverage = None,
            WeatherField::Fog => self.fog = None,
            WeatherField::Rain => self.rain = None,
            WeatherField::Snow => self.snow = None,
            WeatherField::Dust => self.dust = None,
            WeatherField::Thunder => self.thunder = None,
            WeatherField::Wind => self.wind = None,
            WeatherField::Gusts => self.gusts = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_value_interpolates() {
        let a = WeatherValues::default();
        let b = WeatherValues {
            cloud_coverage: 1.0,
            fog: 1.0,
            rain: 1.0,
            snow: 1.0,
            dust: 1.0,
            thunder: 1.0,
            wind: [10.0, 0.0],
            gusts: 1.0,
        };
        let half = a.lerp(b, 0.5);
        for field in WeatherField::ALL {
            let expected = if field == WeatherField::Wind { 5.0 } else { 0.5 };
            assert!((half.get(field) - expected).abs() < 1e-5, "{field:?}");
        }
        assert_eq!(a.lerp(b, 2.0), b, "t is clamped");
        assert_eq!(a.lerp(b, -1.0), a);
    }

    #[test]
    fn the_wind_through_opposite_directions_passes_through_calm() {
        let east = WeatherValues { wind: [0.0, 8.0], ..Default::default() };
        let west = WeatherValues { wind: [0.0, -8.0], ..Default::default() };
        let half = east.lerp(west, 0.5);
        assert!(half.wind_speed() < 1e-5, "{:?}", half.wind);
        let quarter = east.lerp(west, 0.25);
        assert!((quarter.wind_direction_degrees() - 90.0).abs() < 1e-3, "keeps blowing to the right");
    }

    #[test]
    fn overrides_pin_and_release() {
        let base = WeatherValues { rain: 0.6, wind: [3.0, 4.0], ..Default::default() };
        let mut pins = WeatherOverrides::default();
        pins.pin(WeatherField::Rain, 0.0, 0.0);
        pins.pin(WeatherField::Wind, 2.0, 90.0);
        let v = pins.apply(base);
        assert_eq!(v.rain, 0.0);
        assert!((v.wind[0]).abs() < 1e-5 && (v.wind[1] - 2.0).abs() < 1e-5);
        assert!(pins.is_pinned(WeatherField::Rain));
        pins.release(WeatherField::Rain);
        assert_eq!(pins.apply(base).rain, 0.6);
    }

    #[test]
    fn setting_the_wind_speed_keeps_its_direction() {
        let mut v = WeatherValues { wind: [3.0, 4.0], ..Default::default() };
        v.set(WeatherField::Wind, 10.0);
        assert!((v.wind[0] - 6.0).abs() < 1e-5 && (v.wind[1] - 8.0).abs() < 1e-5);
        assert_eq!(WeatherField::parse("Cloud Coverage"), Some(WeatherField::CloudCoverage));
        assert_eq!(WeatherField::parse("snow"), Some(WeatherField::Snow));
        assert_eq!(WeatherField::parse("hail"), None);
    }
}
