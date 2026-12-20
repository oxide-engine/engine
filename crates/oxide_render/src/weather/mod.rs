//! The weather of the level ([docs/weather.md](../../../../docs/weather.md)).
//!
//! The [`Sky`] holds the preset path, the overrides by value and the surface settings;
//! here they become the continuous values of the level ([`LevelWeather`]), in this
//! order:
//!
//! 1. the preset of the Sky, or of the climate when the Sky has a forecast, or the one
//!    gameplay asked for ([`WeatherControl::preset`]), faded over the transition;
//! 2. the overrides by value of the Sky;
//! 3. the values pinned by gameplay ([`WeatherControl::pins`]).
//!
//! The editor's *Preview Weather* ([`WeatherPreview`]) replaces all of it with one
//! preset without touching the level. Zones come on top, at each place ([`zones`]): what
//! is drawn and heard around the camera reads [`ViewWeather`], not the level's weather.
//!
//! The level's time is the clock of the materials ([`MaterialClock`]): in the editor
//! it runs outside Play too, so rain falls and the wind blows in the viewport as in the
//! game. Gusts, lightning and the forecast are functions of it and of the Sky's seed.

pub mod cover;
pub mod depth_map;
pub mod effects;
pub mod far_rain;
pub mod gpu;
pub mod lightning;
pub mod overcast;
pub mod surface;
pub mod zones;

pub use cover::WeatherCover;
pub use gpu::WaterWetness;
pub use zones::{ViewWeather, WeatherAt};

use bevy::asset::{AssetLoader, LoadContext, io::Reader};
use bevy::camera::Camera3d;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use oxide_weather_core::{
    Climate, LightningStrike as ScheduledStrike, Season, SurfaceState, WeatherOverrides, WeatherPreset, WeatherValues, engine_climate,
    engine_preset, forecast_at, gust, is_engine_preset, season_at, step_surface, strikes_between, temperature,
};

use crate::material_graph::clock::MaterialClock;
use crate::patina::surface_cache::PatinaInternal;
use crate::settings::RenderInternal;
use crate::sky::{Sky, SurfaceMode, sun_direction, sun_visibility};

/// A `.oxweather` of the Content.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct WeatherPresetAsset(pub WeatherPreset);

/// A `.oxclimate` of the Content.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct ClimateAsset(pub Climate);

#[derive(Default, TypePath)]
struct WeatherPresetLoader;

impl AssetLoader for WeatherPresetLoader {
    type Asset = WeatherPresetAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8_lossy(&bytes);
        WeatherPreset::from_ron(&text).map(WeatherPresetAsset).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.0))
    }

    fn extensions(&self) -> &[&str] {
        &[oxide_weather_core::PRESET_EXTENSION]
    }
}

#[derive(Default, TypePath)]
struct ClimateLoader;

impl AssetLoader for ClimateLoader {
    type Asset = ClimateAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8_lossy(&bytes);
        Climate::from_ron(&text).map(ClimateAsset).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    fn extensions(&self) -> &[&str] {
        &[oxide_weather_core::CLIMATE_EXTENSION]
    }
}

/// Where a value of the weather comes from, for `weather.state`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WeatherSource {
    #[default]
    Preset,
    Sky,
    Gameplay,
}

/// The weather of the level at this frame: steps 1–3 of the module documentation,
/// without zones. The same for every player; the sea uses this one.
#[derive(Resource, Clone, Debug, Default)]
pub struct LevelWeather {
    /// There is a Sky in the level (otherwise the values are calm and clear).
    pub active: bool,
    /// The preset the values are going to (or are at).
    pub preset: String,
    /// The preset's name, for the editor.
    pub preset_name: String,
    /// 0–1 of the transition towards `preset` (1 = arrived).
    pub transition: f32,
    pub values: WeatherValues,
    /// The surface state (simulated or the Sky's manual values).
    pub surface: SurfaceState,
    /// The factor of the gust on the steady wind at this moment.
    pub gust: f32,
    /// The wind of this moment, gust included, m/s `[x, y]`.
    pub wind_now: [f32; 2],
    /// The level's time in seconds (the materials' clock).
    pub time: f64,
    /// The Sky's seed: gusts and lightning are functions of it and of the time.
    pub seed: u64,
    /// How much direct sun reaches the ground (sun height × clear sky), 0–1.
    pub sun: f32,
    /// The season and the air temperature (°C), a value for gameplay.
    pub season: Option<Season>,
    pub temperature: f32,
    /// Values that do not come from the preset.
    pub pinned_by_sky: Vec<&'static str>,
    pub pinned_by_gameplay: Vec<&'static str>,
}

/// What gameplay (Rust, Tarsia, the control API, the Live binds) asked of the weather.
/// Runtime only, never saved in the level.
#[derive(Resource, Clone, Debug, Default)]
pub struct WeatherControl {
    /// A preset instead of the Sky's, with its transition in seconds.
    pub preset: Option<(String, f32)>,
    /// Values pinned whatever the preset and the Sky say.
    pub pins: WeatherOverrides,
    /// Strikes asked for at a position of the world.
    pub strikes: Vec<Vec3>,
}

/// The editor's *Preview Weather*: one preset shown in the viewport without changing
/// the level. `None` = off.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct WeatherPreview(pub Option<String>);

/// The camera the weather is drawn and heard around (the biggest active one).
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct WeatherViewer {
    pub entity: Option<Entity>,
    pub position: Vec3,
}

/// The preset changed (`from` and `to` are paths).
#[derive(Message, Clone, Debug)]
pub struct WeatherChanged {
    pub from: String,
    pub to: String,
}

/// Rain or snow started or stopped falling (with a little hysteresis).
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrecipitationChanged {
    RainStarted,
    RainStopped,
    SnowStarted,
    SnowStopped,
}

/// Lightning struck.
#[derive(Message, Clone, Copy, Debug)]
pub struct LightningStrike {
    /// Where it hit the ground.
    pub position: Vec3,
    /// From the camera, metres.
    pub distance: f32,
    /// Flashes along the same path (1–3).
    pub flashes: u32,
    /// The seed of the shape of the bolt.
    pub seed: u64,
    /// Level time of the strike, seconds.
    pub time: f64,
}

/// The strikes of the last few seconds, for the flash and the thunder.
#[derive(Resource, Clone, Debug, Default)]
pub struct RecentStrikes(pub Vec<LightningStrike>);

#[derive(SystemSet, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum WeatherSystems {
    /// [`LevelWeather`] and [`ViewWeather`] are written.
    Resolve,
}

/// The transition in progress and the files in use.
#[derive(Default)]
struct Resolver {
    target_path: String,
    target: Option<WeatherValues>,
    from: WeatherValues,
    current: Option<WeatherValues>,
    elapsed: f32,
    duration: f32,
    presets: HashMap<String, Handle<WeatherPresetAsset>>,
    climates: HashMap<String, Handle<ClimateAsset>>,
    raining: bool,
    snowing: bool,
}

pub struct WeatherPlugin;

impl Plugin for WeatherPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<WeatherPresetAsset>()
            .init_asset::<ClimateAsset>()
            .register_asset_loader(WeatherPresetLoader)
            .register_asset_loader(ClimateLoader)
            .init_resource::<LevelWeather>()
            .init_resource::<ViewWeather>()
            .init_resource::<zones::ZoneWeathers>()
            .init_resource::<WeatherControl>()
            .init_resource::<WeatherPreview>()
            .init_resource::<WeatherViewer>()
            .init_resource::<RecentStrikes>()
            .add_message::<WeatherChanged>()
            .add_message::<PrecipitationChanged>()
            .add_message::<LightningStrike>()
            .add_systems(
                PostUpdate,
                (
                    find_viewer,
                    resolve_level_weather,
                    zones::resolve_zone_weathers,
                    zones::resolve_view_weather,
                    strike_lightning,
                    clear_strike_requests,
                )
                    .chain()
                    .in_set(WeatherSystems::Resolve),
            );
        depth_map::build(app);
        gpu::build(app);
        effects::build(app);
        surface::build(app);
        lightning::build(app);
        cover::build(app);
        overcast::build(app);
        far_rain::build(app);
    }
}

/// The camera the weather follows: the active 3D camera with the highest order that
/// is not one of the renderer's own.
fn find_viewer(
    cameras: Query<(Entity, &Camera, &GlobalTransform), (With<Camera3d>, Without<RenderInternal>, Without<PatinaInternal>)>,
    mut viewer: ResMut<WeatherViewer>,
) {
    let best = cameras.iter().filter(|(_, camera, _)| camera.is_active).max_by_key(|(entity, camera, _)| (camera.order, std::cmp::Reverse(*entity)));
    let wanted = match best {
        Some((entity, _, transform)) => WeatherViewer { entity: Some(entity), position: transform.translation() },
        None => WeatherViewer { entity: None, position: viewer.position },
    };
    if viewer.entity != wanted.entity || viewer.position != wanted.position {
        *viewer = wanted;
    }
}

/// A preset by path: the engine's from code, the project's from the Content (until it
/// is loaded: `None`).
fn preset_of(path: &str, resolver: &mut Resolver, assets: &AssetServer, files: &Assets<WeatherPresetAsset>) -> Option<WeatherPreset> {
    if path.is_empty() {
        return None;
    }
    if is_engine_preset(path) {
        return engine_preset(path);
    }
    let handle = resolver.presets.entry(path.to_string()).or_insert_with(|| assets.load(path.to_string())).clone();
    files.get(&handle).map(|asset| asset.0.clone())
}

fn climate_of(path: &str, resolver: &mut Resolver, assets: &AssetServer, files: &Assets<ClimateAsset>) -> Option<Climate> {
    if path.is_empty() {
        return None;
    }
    if path.starts_with("engine://") {
        return engine_climate(path);
    }
    let handle = resolver.climates.entry(path.to_string()).or_insert_with(|| assets.load(path.to_string())).clone();
    files.get(&handle).map(|asset| asset.0.clone())
}

/// The level's hours since 1 January, 00:00, for the forecast.
pub fn level_hours(sky: &Sky) -> f64 {
    (sky.day_of_year.max(1.0) as f64 - 1.0) * 24.0 + sky.time_of_day as f64
}

#[allow(clippy::too_many_arguments)]
fn resolve_level_weather(
    skies: Query<(Entity, &Sky)>,
    clock: Res<MaterialClock>,
    game: Res<Time<Virtual>>,
    control: Res<WeatherControl>,
    preview: Res<WeatherPreview>,
    assets: Res<AssetServer>,
    preset_files: Res<Assets<WeatherPresetAsset>>,
    climate_files: Res<Assets<ClimateAsset>>,
    mut weather: ResMut<LevelWeather>,
    mut changed: MessageWriter<WeatherChanged>,
    mut precipitation: MessageWriter<PrecipitationChanged>,
    mut resolver: Local<Resolver>,
) {
    let time = clock.elapsed.as_secs_f64();
    let dt = clock.delta.as_secs_f32();
    let Some((_, sky)) = skies.iter().min_by_key(|(entity, _)| *entity) else {
        if weather.active {
            *weather = LevelWeather { time, ..default() };
        }
        let presets = std::mem::take(&mut resolver.presets);
        let climates = std::mem::take(&mut resolver.climates);
        *resolver = Resolver { presets, climates, ..default() };
        return;
    };
    let seed = sky.weather_seed as u64;

    // 1. Which preset: the editor's preview, gameplay, the forecast, the Sky.
    let mut season = None;
    let climate = climate_of(&sky.forecast, &mut resolver, &assets, &climate_files);
    if climate.is_some() {
        season = Some(season_at(sky.day_of_year, sky.days_per_year, sky.latitude));
    }
    let (path, transition) = if let Some(path) = &preview.0 {
        (path.clone(), 0.0)
    } else if let Some((path, seconds)) = &control.preset {
        (path.clone(), *seconds)
    } else if let Some(forecast) = climate.as_ref().and_then(|c| forecast_at(c, level_hours(sky), seed, sky.days_per_year, sky.latitude)) {
        (forecast.preset, sky.weather_transition)
    } else {
        (sky.weather.clone(), sky.weather_transition)
    };
    let preset = preset_of(&path, &mut resolver, &assets, &preset_files);
    // Not loaded yet (or missing): keep what there is.
    let target = preset.as_ref().map(|p| p.values(sky.wind_direction)).or(resolver.target).unwrap_or_default();

    // The editor outside Play changes at once, as does a transition of 0 seconds.
    let instant = game.is_paused() || transition <= 0.0 || resolver.current.is_none();
    if resolver.target != Some(target) {
        if resolver.target_path != path && !resolver.target_path.is_empty() {
            changed.write(WeatherChanged { from: resolver.target_path.clone(), to: path.clone() });
        }
        resolver.from = resolver.current.unwrap_or(target);
        resolver.target = Some(target);
        resolver.elapsed = 0.0;
        resolver.duration = transition;
    }
    resolver.target_path = path.clone();
    resolver.elapsed += game.delta_secs();
    let progress = if instant || resolver.duration <= 0.0 { 1.0 } else { (resolver.elapsed / resolver.duration).min(1.0) };
    let faded = resolver.from.lerp(target, progress);
    resolver.current = Some(faded);

    // 2 and 3: the Sky's pins, then gameplay's (the preview shows the preset alone).
    let sky_pins = sky.overrides.to_overrides();
    let values = if preview.0.is_some() { faded } else { control.pins.apply(sky_pins.apply(faded)) };
    let pinned = |pins: &WeatherOverrides| oxide_weather_core::WeatherField::ALL.into_iter().filter(|f| pins.is_pinned(*f)).map(|f| f.name()).collect::<Vec<_>>();

    // Wind of this moment.
    let gust_factor = gust(time, seed, values.gusts);
    let wind_now = [values.wind[0] * gust_factor, values.wind[1] * gust_factor];

    // Sun on the ground and the surface state.
    let sun_dir = sun_direction(sky);
    let sun = sun_visibility(sun_dir) * sun_dir.z.max(0.0).sqrt() * (1.0 - values.cloud_coverage).clamp(0.0, 1.0);
    let surface = match sky.surface.mode {
        SurfaceMode::Manual => sky.surface.manual(),
        SurfaceMode::Simulated => step_surface(weather.surface, &values, &sky.surface.rates(), sun, dt),
    };

    // Temperature, from the forecast's climate or a temperate one.
    let reference = climate.clone().or_else(|| engine_climate("temperate")).unwrap_or_default();
    let temp_season = season.unwrap_or_else(|| season_at(sky.day_of_year, sky.days_per_year, sky.latitude));
    let temperature = temperature(&reference, temp_season, sky.time_of_day, values.cloud_coverage, values.rain, values.snow);

    // Events: rain and snow with hysteresis, so a value hovering near zero does not flicker.
    let raining = if resolver.raining { values.rain > 0.02 } else { values.rain > 0.05 };
    if raining != resolver.raining {
        precipitation.write(if raining { PrecipitationChanged::RainStarted } else { PrecipitationChanged::RainStopped });
        resolver.raining = raining;
    }
    let snowing = if resolver.snowing { values.snow > 0.02 } else { values.snow > 0.05 };
    if snowing != resolver.snowing {
        precipitation.write(if snowing { PrecipitationChanged::SnowStarted } else { PrecipitationChanged::SnowStopped });
        resolver.snowing = snowing;
    }

    let preset_name = preset.map(|p| p.name).unwrap_or_else(|| weather.preset_name.clone());
    *weather = LevelWeather {
        active: true,
        preset: path,
        preset_name,
        transition: progress,
        values,
        surface,
        gust: gust_factor,
        wind_now,
        time,
        seed,
        sun,
        season,
        temperature,
        pinned_by_sky: pinned(&sky_pins),
        pinned_by_gameplay: pinned(&control.pins),
    };
}

/// Lightning where the camera is: the schedule of its weather and what gameplay asked for.
fn strike_lightning(
    weather: Res<ViewWeather>,
    control: Res<WeatherControl>,
    viewer: Res<WeatherViewer>,
    mut recent: ResMut<RecentStrikes>,
    mut strikes_out: MessageWriter<LightningStrike>,
    mut last_time: Local<Option<f64>>,
) {
    // Lightning: the schedule between the last frame and this one, and gameplay's.
    let (time, seed) = (weather.time, weather.seed);
    let from = last_time.unwrap_or(time);
    *last_time = weather.active.then_some(time);
    if !weather.active {
        return;
    }
    let ground = viewer.position.with_z(0.0);
    let mut fresh: Vec<LightningStrike> = strikes_between(from, time, seed, weather.values.thunder)
        .into_iter()
        .map(|s: ScheduledStrike| LightningStrike {
            position: ground + Vec3::new(s.offset[0], s.offset[1], 0.0),
            distance: s.distance,
            flashes: s.flashes,
            seed: s.seed,
            time: s.time,
        })
        .collect();
    for (index, position) in control.strikes.iter().enumerate() {
        fresh.push(LightningStrike {
            position: *position,
            distance: position.distance(viewer.position),
            flashes: 2,
            seed: oxide_weather_core::hash_u64(seed ^ 0xB017, (time * 1000.0) as u64 + index as u64),
            time,
        });
    }
    for strike in &fresh {
        strikes_out.write(*strike);
    }
    recent.0.retain(|s| time - s.time < 30.0 && s.time <= time);
    recent.0.extend(fresh);
}

/// Clears what gameplay asked for once per frame (the strikes are one-shot).
pub fn clear_strike_requests(mut control: ResMut<WeatherControl>) {
    if !control.strikes.is_empty() {
        control.strikes.clear();
    }
}

#[cfg(test)]
mod tests;
