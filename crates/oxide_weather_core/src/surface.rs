//! What the weather leaves on the ground: it builds up and goes away over time.

use serde::{Deserialize, Serialize};

use crate::values::WeatherValues;

/// The state of the surfaces, every value 0–1.
#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SurfaceState {
    /// How wet the exposed surfaces are.
    pub wetness: f32,
    /// How much of the flat ground holds water.
    pub puddles: f32,
    /// How much of the surfaces facing up is white.
    pub snow_cover: f32,
    /// A film of sand and dust.
    pub dust_cover: f32,
}

/// How fast the surfaces change, in seconds of game time.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SurfaceRates {
    /// A downpour wets a dry ground in this time (a drizzle in four times as long).
    pub wet_time: f32,
    /// A soaked ground dries in this time, in the open with no sun and no wind.
    pub dry_time: f32,
    /// A heavy snowfall whitens the ground in this time.
    pub snow_time: f32,
    /// Full snow cover melts in this time under rain or a full sun.
    pub melt_time: f32,
}

impl Default for SurfaceRates {
    fn default() -> Self {
        Self { wet_time: 60.0, dry_time: 300.0, snow_time: 240.0, melt_time: 600.0 }
    }
}

/// Puddles fill and drain this many times slower than the ground wets and dries.
const PUDDLE_SLOWDOWN: f32 = 3.0;

/// One step of `dt` seconds. `sun` (0–1) is how much direct sun reaches the ground (the
/// sun's height and the clouds): it dries the ground and melts snow, as does the wind.
pub fn step_surface(state: SurfaceState, weather: &WeatherValues, rates: &SurfaceRates, sun: f32, dt: f32) -> SurfaceState {
    if dt <= 0.0 {
        return state;
    }
    let time = |seconds: f32| seconds.max(0.01);
    let sun = sun.clamp(0.0, 1.0);
    let rain = weather.rain.clamp(0.0, 1.0);
    let snow = weather.snow.clamp(0.0, 1.0);
    let dust = weather.dust.clamp(0.0, 1.0);
    let mut next = state;

    // Snow builds while it snows; rain and sun melt it, and the melt water wets the
    // ground. While it snows the sun does not melt it.
    let melt_drive = rain + if snow > 0.01 { 0.0 } else { sun };
    let melted = (melt_drive * dt / time(rates.melt_time)).min(next.snow_cover);
    next.snow_cover = (next.snow_cover - melted + snow * dt / time(rates.snow_time)).clamp(0.0, 1.0);

    // Wetness: the rain wets, the melt water wets; otherwise it dries, faster in the
    // sun and the wind.
    let wetting = rain * dt / time(rates.wet_time) + melted;
    if wetting > 0.0 {
        next.wetness = (next.wetness + wetting).min(1.0);
    } else {
        let wind = (weather.wind_speed() / 10.0).min(2.0);
        let drying = (1.0 + 2.0 * sun + wind) * dt / time(rates.dry_time);
        next.wetness = (next.wetness - drying).max(0.0);
    }

    // Puddles fill once the ground is soaked, and drain more slowly than it dries.
    if rain > 0.01 && next.wetness >= 0.99 {
        next.puddles = (next.puddles + rain * dt / time(rates.wet_time * PUDDLE_SLOWDOWN)).min(1.0);
    } else if rain <= 0.01 {
        let drying = (1.0 + sun) * dt / time(rates.dry_time * PUDDLE_SLOWDOWN);
        next.puddles = (next.puddles - drying).max(0.0);
    }
    // There is no puddle on a dry ground.
    next.puddles = next.puddles.min(next.wetness);

    // Dust settles while it blows and the rain washes it away.
    next.dust_cover = (next.dust_cover + dust * dt / time(rates.snow_time) - rain * dt / time(rates.wet_time)).clamp(0.0, 1.0);
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut state: SurfaceState, weather: WeatherValues, sun: f32, seconds: f32) -> SurfaceState {
        let rates = SurfaceRates::default();
        let steps = (seconds / 0.5) as usize;
        for _ in 0..steps {
            state = step_surface(state, &weather, &rates, sun, 0.5);
        }
        state
    }

    #[test]
    fn rain_wets_then_fills_puddles_and_the_ground_dries_afterwards() {
        let rain = WeatherValues { rain: 1.0, ..Default::default() };
        let wet = run(SurfaceState::default(), rain, 0.0, 30.0);
        assert!(wet.wetness > 0.4 && wet.wetness < 0.6 && wet.puddles == 0.0, "{wet:?}");
        let soaked = run(wet, rain, 0.0, 400.0);
        assert_eq!(soaked.wetness, 1.0);
        assert!(soaked.puddles > 0.9, "{soaked:?}");
        let after = run(soaked, WeatherValues::default(), 0.0, 320.0);
        assert_eq!(after.wetness, 0.0);
        assert_eq!(after.puddles, 0.0, "no puddle on dry ground");
        let sunny = run(soaked, WeatherValues::default(), 1.0, 120.0);
        let shade = run(soaked, WeatherValues::default(), 0.0, 120.0);
        assert!(sunny.wetness < shade.wetness, "the sun dries faster");
    }

    #[test]
    fn snow_builds_and_melts_into_wetness() {
        let snowing = WeatherValues { snow: 1.0, ..Default::default() };
        let white = run(SurfaceState::default(), snowing, 1.0, 240.0);
        assert!(white.snow_cover > 0.99, "{white:?}");
        assert_eq!(white.wetness, 0.0, "the sun does not melt it while it snows");
        let thaw = run(white, WeatherValues::default(), 1.0, 60.0);
        assert!(thaw.snow_cover < white.snow_cover && thaw.wetness > 0.0, "{thaw:?}");
        let rain_on_snow = run(white, WeatherValues { rain: 1.0, ..Default::default() }, 0.0, 700.0);
        assert_eq!(rain_on_snow.snow_cover, 0.0);
    }

    #[test]
    fn rain_washes_the_dust_away() {
        let dusty = run(SurfaceState::default(), WeatherValues { dust: 1.0, ..Default::default() }, 1.0, 300.0);
        assert!(dusty.dust_cover > 0.99);
        let washed = run(dusty, WeatherValues { rain: 0.6, ..Default::default() }, 0.0, 200.0);
        assert_eq!(washed.dust_cover, 0.0);
    }

    #[test]
    fn a_still_clock_changes_nothing() {
        let state = SurfaceState { wetness: 0.5, ..Default::default() };
        let rain = WeatherValues { rain: 1.0, ..Default::default() };
        assert_eq!(step_surface(state, &rain, &SurfaceRates::default(), 0.0, 0.0), state);
    }
}
