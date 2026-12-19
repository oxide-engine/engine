//! The weather of OxideEngine without Bevy ([docs/weather.md](../../../docs/weather.md)).
//!
//! The weather is a set of **continuous values** ([`WeatherValues`]); presets
//! ([`WeatherPreset`], `.oxweather`), transitions, the forecast ([`Climate`],
//! `.oxclimate`) and later the zones only decide those numbers, and everything that
//! draws or plays reads only them. This crate holds the values and the pure functions
//! of time (gusts, lightning schedule, forecast, temperature) so that the game, the
//! editor and the tests give the same answer for the same time and seed.
//!
//! Axes as in the rest of the engine: Z up, X forward, Y right. The wind is a vector on
//! the ground plane, `[x, y]` in metres per second.

mod climate;
mod gusts;
mod lightning;
mod noise;
mod preset;
mod surface;
mod values;

pub use climate::{Climate, ClimateEntry, Season, SeasonClimate, engine_climate, engine_climates, forecast, forecast_at, season_at, temperature};
pub use gusts::gust;
pub use lightning::{LightningStrike, mean_strike_interval, strikes_between};
pub use noise::{hash01, hash_u64};
pub use preset::{
    ENGINE_PREFIX, PresetError, WeatherIcon, WeatherPreset, engine_preset, engine_preset_path, engine_presets, is_engine_preset,
};
pub use surface::{SurfaceRates, SurfaceState, step_surface};
pub use values::{WeatherField, WeatherOverrides, WeatherValues};

/// File extension of weather presets.
pub const PRESET_EXTENSION: &str = "oxweather";
/// File extension of climates.
pub const CLIMATE_EXTENSION: &str = "oxclimate";
