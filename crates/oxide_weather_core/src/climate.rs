//! Climates (`.oxclimate`), seasons, the forecast and the temperature.
//!
//! The forecast is a **function of the level's time and a seed**, not a running random
//! generator: asking what is coming, resuming a saved game and every player of a
//! multiplayer game give the same weather.

use serde::{Deserialize, Serialize};

use crate::noise::{hash_u64, hash01};
use crate::preset::{WeatherIcon, engine_preset_path};

/// The four seasons.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Season {
    Spring,
    Summer,
    Autumn,
    Winter,
}

impl Season {
    pub fn label(self) -> &'static str {
        match self {
            Self::Spring => "Spring",
            Self::Summer => "Summer",
            Self::Autumn => "Autumn",
            Self::Winter => "Winter",
        }
    }
}

/// One preset a season may have.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ClimateEntry {
    /// `engine://weather/rain` or a project preset under `Content`.
    pub preset: String,
    /// How often, relative to the other entries of the season.
    pub weight: f32,
    /// Shortest and longest it lasts, in hours of the level.
    pub min_hours: f32,
    pub max_hours: f32,
}

impl Default for ClimateEntry {
    fn default() -> Self {
        Self { preset: engine_preset_path(WeatherIcon::PartlyCloudy), weight: 1.0, min_hours: 4.0, max_hours: 12.0 }
    }
}

/// A season of a climate: what weather it has and how warm it is.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SeasonClimate {
    pub weather: Vec<ClimateEntry>,
    /// Usual afternoon high, °C.
    pub day: f32,
    /// Usual night low, °C.
    pub night: f32,
}

/// A climate: the weather of each season.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Climate {
    pub name: String,
    pub spring: SeasonClimate,
    pub summer: SeasonClimate,
    pub autumn: SeasonClimate,
    pub winter: SeasonClimate,
}

impl Climate {
    pub fn season(&self, season: Season) -> &SeasonClimate {
        match season {
            Season::Spring => &self.spring,
            Season::Summer => &self.summer,
            Season::Autumn => &self.autumn,
            Season::Winter => &self.winter,
        }
    }

    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::from_str::<Self>(text).map_err(|error| format!("climate: {error}"))
    }

    pub fn to_ron(&self) -> String {
        let config = ron::ser::PrettyConfig::new().struct_names(false);
        ron::ser::to_string_pretty(self, config).unwrap_or_default()
    }
}

/// The season on `day_of_year` (1–365 scaled to `days_per_year`) at `latitude`: the
/// southern hemisphere has the opposite season.
pub fn season_at(day_of_year: f32, days_per_year: f32, latitude: f32) -> Season {
    let days = days_per_year.max(1.0);
    // Fraction of the year, 0 on 1 January.
    let mut year = ((day_of_year - 1.0) / days).rem_euclid(1.0);
    if latitude < 0.0 {
        year = (year + 0.5).rem_euclid(1.0);
    }
    // Equinoxes and solstices: 20 March, 21 June, 22 September, 21 December.
    match year {
        y if y < 79.0 / 365.0 => Season::Winter,
        y if y < 172.0 / 365.0 => Season::Spring,
        y if y < 265.0 / 365.0 => Season::Summer,
        y if y < 355.0 / 365.0 => Season::Autumn,
        _ => Season::Winter,
    }
}

/// One stretch of the forecast.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Forecast {
    pub preset: String,
    /// Start and end in hours of the level.
    pub start: f64,
    pub end: f64,
    pub season: Season,
}

/// The chain of presets restarts every this many hours, so that the forecast of any
/// hour costs a few steps. A restart may change the weather, like any other change.
const ANCHOR_HOURS: f64 = 72.0;

/// The preset in effect at `hours` of the level (hours since 1 January, 00:00, of
/// the first year), for `climate` and `seed`.
pub fn forecast_at(climate: &Climate, hours: f64, seed: u64, days_per_year: f32, latitude: f32) -> Option<Forecast> {
    let anchor = (hours / ANCHOR_HOURS).floor();
    let mut start = anchor * ANCHOR_HOURS;
    let anchor_end = start + ANCHOR_HOURS;
    let anchor_seed = hash_u64(seed, anchor as i64 as u64);
    let mut previous: Option<String> = None;
    for step in 0u64..10_000 {
        let season = season_at((start / 24.0) as f32 + 1.0, days_per_year, latitude);
        let entries = &climate.season(season).weather;
        let entry = pick(entries, hash01(anchor_seed, step * 2), previous.as_deref())?;
        let span = entry.max_hours.max(entry.min_hours).max(0.1);
        let duration = entry.min_hours.max(0.1) + (span - entry.min_hours.max(0.1)) * hash01(anchor_seed, step * 2 + 1);
        let end = (start + duration as f64).min(anchor_end);
        if hours < end {
            return Some(Forecast { preset: entry.preset.clone(), start, end, season });
        }
        previous = Some(entry.preset.clone());
        start = end;
    }
    None
}

/// The forecast for the next `hours` from `now`: the stretches in order.
pub fn forecast(climate: &Climate, now: f64, hours: f64, seed: u64, days_per_year: f32, latitude: f32) -> Vec<Forecast> {
    let mut out: Vec<Forecast> = Vec::new();
    let mut t = now;
    while t < now + hours {
        let Some(stretch) = forecast_at(climate, t, seed, days_per_year, latitude) else { break };
        t = stretch.end.max(t + 1e-6);
        match out.last_mut() {
            // A restart that picked the same preset is one stretch.
            Some(last) if last.preset == stretch.preset && (last.end - stretch.start).abs() < 1e-6 => last.end = stretch.end,
            _ => out.push(stretch),
        }
    }
    out
}

/// A weighted pick that avoids repeating `previous` when there is another choice.
fn pick<'a>(entries: &'a [ClimateEntry], roll: f32, previous: Option<&str>) -> Option<&'a ClimateEntry> {
    let usable = |entry: &&ClimateEntry| entry.weight > 0.0 && (entries.len() < 2 || Some(entry.preset.as_str()) != previous);
    let total: f32 = entries.iter().filter(usable).map(|entry| entry.weight).sum();
    if total <= 0.0 {
        return entries.first();
    }
    let mut target = roll * total;
    for entry in entries.iter().filter(usable) {
        if target < entry.weight {
            return Some(entry);
        }
        target -= entry.weight;
    }
    entries.iter().filter(usable).last()
}

/// The air temperature, °C, at `hour` (0–24) of a day of `season`: the night low near
/// dawn, the day high in mid-afternoon; clouds narrow the swing and rain cools.
pub fn temperature(climate: &Climate, season: Season, hour: f32, cloud_coverage: f32, rain: f32, snow: f32) -> f32 {
    let s = climate.season(season);
    let mean = (s.day + s.night) * 0.5;
    let swing = (s.day - s.night) * 0.5 * (1.0 - 0.5 * cloud_coverage.clamp(0.0, 1.0));
    // Coldest at 5:00, warmest at 15:00: half a cosine up over ten hours, half a
    // cosine down over the other fourteen.
    let since_dawn = (hour - 5.0).rem_euclid(24.0);
    let rise = if since_dawn < 10.0 {
        0.5 - 0.5 * (since_dawn / 10.0 * std::f32::consts::PI).cos()
    } else {
        0.5 + 0.5 * ((since_dawn - 10.0) / 14.0 * std::f32::consts::PI).cos()
    };
    let mut t = mean + swing * (2.0 * rise - 1.0);
    t -= 3.0 * rain.clamp(0.0, 1.0);
    if snow > 0.01 {
        t = t.min(0.5);
    }
    t
}

fn entry(icon: WeatherIcon, weight: f32, min_hours: f32, max_hours: f32) -> ClimateEntry {
    ClimateEntry { preset: engine_preset_path(icon), weight, min_hours, max_hours }
}

fn season(day: f32, night: f32, weather: Vec<ClimateEntry>) -> SeasonClimate {
    SeasonClimate { weather, day, night }
}

/// The climates the engine ships, by id.
pub fn engine_climates() -> Vec<(&'static str, Climate)> {
    ["temperate", "mediterranean", "tropical", "desert", "alpine", "arctic"]
        .into_iter()
        .filter_map(|id| engine_climate(id).map(|climate| (id, climate)))
        .collect()
}

/// An engine climate (`temperate`, `engine://climate/temperate`). The temperatures are
/// rounded typical highs and lows of public climate normals for such places; the
/// weights are rough shares of the kinds of day.
pub fn engine_climate(id: &str) -> Option<Climate> {
    use WeatherIcon::*;
    let id = id.strip_prefix("engine://climate/").unwrap_or(id).to_ascii_lowercase();
    let climate = match id.as_str() {
        "temperate" => Climate {
            name: "Temperate".into(),
            spring: season(
                15.0,
                5.0,
                vec![entry(Clear, 1.0, 6.0, 24.0), entry(PartlyCloudy, 2.0, 6.0, 24.0), entry(Cloudy, 1.5, 4.0, 18.0), entry(LightRain, 1.5, 2.0, 10.0), entry(Rain, 0.7, 2.0, 8.0), entry(Foggy, 0.4, 2.0, 6.0)],
            ),
            summer: season(
                24.0,
                13.0,
                vec![entry(Clear, 2.5, 8.0, 36.0), entry(PartlyCloudy, 2.0, 6.0, 24.0), entry(Cloudy, 0.8, 4.0, 12.0), entry(LightRain, 0.6, 1.0, 6.0), entry(Thunderstorm, 0.4, 1.0, 3.0)],
            ),
            autumn: season(
                14.0,
                6.0,
                vec![entry(PartlyCloudy, 1.0, 6.0, 18.0), entry(Cloudy, 1.5, 6.0, 24.0), entry(Overcast, 1.5, 6.0, 24.0), entry(LightRain, 1.5, 2.0, 12.0), entry(Rain, 1.2, 2.0, 10.0), entry(Foggy, 0.8, 2.0, 8.0)],
            ),
            winter: season(
                5.0,
                -1.0,
                vec![entry(Clear, 0.8, 6.0, 24.0), entry(Overcast, 2.0, 8.0, 36.0), entry(LightRain, 1.0, 2.0, 10.0), entry(LightSnow, 1.0, 2.0, 10.0), entry(Snow, 0.4, 2.0, 8.0), entry(Foggy, 0.8, 3.0, 10.0)],
            ),
        },
        "mediterranean" => Climate {
            name: "Mediterranean".into(),
            spring: season(20.0, 11.0, vec![entry(Clear, 2.5, 8.0, 36.0), entry(PartlyCloudy, 2.0, 6.0, 24.0), entry(Cloudy, 0.7, 4.0, 12.0), entry(LightRain, 0.6, 2.0, 8.0)]),
            summer: season(30.0, 19.0, vec![entry(Clear, 5.0, 12.0, 72.0), entry(PartlyCloudy, 1.0, 4.0, 12.0), entry(Thunderstorm, 0.1, 1.0, 3.0)]),
            autumn: season(
                23.0,
                14.0,
                vec![entry(Clear, 2.0, 8.0, 36.0), entry(PartlyCloudy, 1.5, 6.0, 24.0), entry(Cloudy, 1.0, 4.0, 12.0), entry(Rain, 0.6, 2.0, 8.0), entry(Thunderstorm, 0.3, 1.0, 4.0)],
            ),
            winter: season(15.0, 7.0, vec![entry(Clear, 1.5, 8.0, 24.0), entry(PartlyCloudy, 1.5, 6.0, 24.0), entry(Overcast, 1.0, 6.0, 18.0), entry(Rain, 1.2, 2.0, 12.0)]),
        },
        "tropical" => Climate {
            name: "Tropical".into(),
            spring: season(32.0, 24.0, vec![entry(PartlyCloudy, 2.0, 4.0, 12.0), entry(Cloudy, 1.0, 2.0, 8.0), entry(Rain, 1.0, 1.0, 4.0), entry(Thunderstorm, 0.8, 1.0, 3.0)]),
            summer: season(31.0, 24.0, vec![entry(Cloudy, 1.5, 2.0, 8.0), entry(Rain, 2.0, 1.0, 6.0), entry(Thunderstorm, 1.5, 1.0, 4.0), entry(PartlyCloudy, 1.0, 2.0, 8.0)]),
            autumn: season(31.0, 24.0, vec![entry(PartlyCloudy, 1.5, 3.0, 10.0), entry(Cloudy, 1.0, 2.0, 8.0), entry(Rain, 1.5, 1.0, 5.0), entry(Thunderstorm, 1.0, 1.0, 3.0)]),
            winter: season(30.0, 22.0, vec![entry(Clear, 1.5, 6.0, 24.0), entry(PartlyCloudy, 2.0, 4.0, 18.0), entry(LightRain, 0.8, 1.0, 4.0)]),
        },
        "desert" => Climate {
            name: "Desert".into(),
            spring: season(31.0, 15.0, vec![entry(Clear, 5.0, 12.0, 72.0), entry(PartlyCloudy, 1.0, 4.0, 12.0), entry(Dust, 0.8, 2.0, 10.0), entry(DustStorm, 0.2, 1.0, 5.0)]),
            summer: season(40.0, 25.0, vec![entry(Clear, 6.0, 24.0, 96.0), entry(Dust, 1.0, 2.0, 10.0), entry(DustStorm, 0.3, 1.0, 4.0)]),
            autumn: season(32.0, 17.0, vec![entry(Clear, 5.0, 12.0, 72.0), entry(PartlyCloudy, 1.0, 4.0, 12.0), entry(Dust, 0.5, 2.0, 8.0)]),
            winter: season(20.0, 6.0, vec![entry(Clear, 4.0, 12.0, 48.0), entry(PartlyCloudy, 1.5, 4.0, 18.0), entry(LightRain, 0.2, 1.0, 4.0), entry(Dust, 0.3, 2.0, 8.0)]),
        },
        "alpine" => Climate {
            name: "Alpine".into(),
            spring: season(9.0, -1.0, vec![entry(Clear, 1.0, 6.0, 24.0), entry(PartlyCloudy, 1.5, 4.0, 18.0), entry(Overcast, 1.0, 4.0, 18.0), entry(LightSnow, 1.0, 2.0, 10.0), entry(LightRain, 0.8, 2.0, 8.0), entry(Foggy, 0.6, 2.0, 8.0)]),
            summer: season(19.0, 8.0, vec![entry(Clear, 2.0, 6.0, 24.0), entry(PartlyCloudy, 2.0, 4.0, 12.0), entry(Cloudy, 1.0, 2.0, 8.0), entry(Thunderstorm, 0.8, 1.0, 3.0), entry(Rain, 0.6, 2.0, 6.0)]),
            autumn: season(10.0, 1.0, vec![entry(Clear, 1.5, 6.0, 24.0), entry(Overcast, 1.5, 6.0, 24.0), entry(Foggy, 1.0, 3.0, 10.0), entry(LightSnow, 0.8, 2.0, 8.0), entry(Rain, 0.8, 2.0, 8.0)]),
            winter: season(0.0, -9.0, vec![entry(Clear, 1.5, 8.0, 36.0), entry(Overcast, 1.0, 6.0, 24.0), entry(LightSnow, 1.5, 3.0, 12.0), entry(Snow, 1.2, 3.0, 12.0), entry(Blizzard, 0.3, 2.0, 8.0)]),
        },
        "arctic" => Climate {
            name: "Arctic".into(),
            spring: season(-8.0, -18.0, vec![entry(Clear, 1.5, 8.0, 36.0), entry(Overcast, 1.5, 8.0, 24.0), entry(LightSnow, 1.5, 4.0, 12.0), entry(Snow, 0.6, 3.0, 10.0), entry(Blizzard, 0.3, 2.0, 8.0)]),
            summer: season(7.0, 1.0, vec![entry(Overcast, 2.0, 6.0, 24.0), entry(Cloudy, 1.5, 6.0, 18.0), entry(Foggy, 1.2, 3.0, 12.0), entry(LightRain, 1.0, 2.0, 8.0), entry(Clear, 0.8, 6.0, 18.0)]),
            autumn: season(-5.0, -12.0, vec![entry(Overcast, 2.0, 8.0, 24.0), entry(LightSnow, 1.5, 4.0, 12.0), entry(Snow, 1.0, 3.0, 10.0), entry(Foggy, 0.6, 3.0, 10.0)]),
            winter: season(-20.0, -30.0, vec![entry(Clear, 2.0, 12.0, 48.0), entry(Overcast, 1.0, 8.0, 24.0), entry(LightSnow, 1.0, 4.0, 12.0), entry(Blizzard, 0.6, 3.0, 12.0)]),
        },
        _ => return None,
    };
    Some(climate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preset::engine_preset;

    #[test]
    fn seasons_follow_the_day_and_the_hemisphere() {
        assert_eq!(season_at(15.0, 365.0, 45.0), Season::Winter);
        assert_eq!(season_at(180.0, 365.0, 45.0), Season::Summer);
        assert_eq!(season_at(180.0, 365.0, -33.0), Season::Winter);
        assert_eq!(season_at(300.0, 365.0, 10.0), Season::Autumn);
        assert_eq!(season_at(100.0, 365.0, 10.0), Season::Spring);
        // A short year: day 11 of 20 is half-way, in summer.
        assert_eq!(season_at(11.0, 20.0, 45.0), Season::Summer);
    }

    #[test]
    fn the_forecast_is_a_function_of_time_and_seed() {
        let climate = engine_climate("temperate").unwrap();
        let a = forecast_at(&climate, 1234.5, 7, 365.0, 45.0).unwrap();
        let b = forecast_at(&climate, 1234.5, 7, 365.0, 45.0).unwrap();
        assert_eq!(a, b);
        assert!(a.start <= 1234.5 && 1234.5 < a.end);
        // Any hour inside a stretch gives the same stretch, asked in any order.
        let mid = forecast_at(&climate, (a.start + a.end) / 2.0, 7, 365.0, 45.0).unwrap();
        assert_eq!(mid, a);
        let week = forecast(&climate, 2000.0, 168.0, 7, 365.0, 45.0);
        assert!(week.len() > 3);
        for pair in week.windows(2) {
            assert!((pair[0].end - pair[1].start).abs() < 1e-6, "stretches follow one another");
        }
        let other = forecast(&climate, 2000.0, 168.0, 8, 365.0, 45.0);
        assert_ne!(week, other);
    }

    #[test]
    fn the_engine_climates_name_engine_presets_and_round_trip() {
        let climates = engine_climates();
        assert_eq!(climates.len(), 6);
        for (_, climate) in climates {
            for season in [Season::Spring, Season::Summer, Season::Autumn, Season::Winter] {
                let s = climate.season(season);
                assert!(!s.weather.is_empty() && s.day > s.night, "{} {:?}", climate.name, season);
                for entry in &s.weather {
                    assert!(engine_preset(&entry.preset).is_some(), "{}", entry.preset);
                    assert!(entry.max_hours >= entry.min_hours);
                }
            }
            assert_eq!(Climate::from_ron(&climate.to_ron()).unwrap(), climate);
        }
    }

    #[test]
    fn temperature_swings_with_the_hour_and_clouds_narrow_it() {
        let climate = engine_climate("desert").unwrap();
        let afternoon = temperature(&climate, Season::Summer, 15.0, 0.0, 0.0, 0.0);
        let dawn = temperature(&climate, Season::Summer, 5.0, 0.0, 0.0, 0.0);
        assert!((afternoon - 40.0).abs() < 0.01 && (dawn - 25.0).abs() < 0.01, "{afternoon} {dawn}");
        let cloudy = temperature(&climate, Season::Summer, 15.0, 1.0, 0.0, 0.0);
        assert!(cloudy < afternoon);
        assert!(temperature(&climate, Season::Summer, 15.0, 0.0, 0.0, 1.0) <= 0.5);
    }
}
