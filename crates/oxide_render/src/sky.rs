//! The sky as an entity of the level ([`Sky`]), like the Ultra Dynamic
//! Sky actor in another engine: time of day and weather in a single place.
//!
//! - **Sun**: the hour, the day of the year and the latitude give where the sun
//!   is (declination and hour angle, a simple ephemeris); the sun of the scene
//!   (the brightest `DirectionalLight`) turns there, with `sun_illuminance` by
//!   day and off below the horizon. North is +X (forward), east +Y (right):
//!   `north` turns the path of the sun around the level, positive from +X
//!   towards +Y.
//! - **Time**: with `day_length_minutes` > 0 the hour advances with the game time
//!   (still when the game is paused, so also in the editor outside Play).
//! - **Weather**: the path of a preset (`engine://weather/rain` or a project
//!   `.oxweather`), overrides by value and the surface state; [`crate::weather`]
//!   turns them into the continuous values of the level ([`LevelWeather`]), which
//!   decide clouds, fog and wind here ([docs/weather.md](../../../docs/weather.md)).
//! - **Layer**: the sky does not write into the scene's [`RenderSettings`]. It
//!   computes a layer ([`SkyLayer`]) that is put over the resolved
//!   settings of each camera ([`layered`]): physical sky on, clouds and
//!   height fog with the weather; the rest (shape of the clouds, colors,
//!   post-processing) stays that of the Render Settings.
//! - **Exposure**: with `auto_exposure` (on by default) the exposure
//!   follows the sun as a photographer would: as outdoors by day, more open
//!   at sunset and at night, a little more open with an overcast sky. Without it, the one of
//!   the Render Settings applies. With the automatic exposure of the Render Settings too,
//!   the camera then adapts to what it sees, as an eye does in a wood.

use std::borrow::Cow;

use bevy::light::DirectionalLight;
use bevy::prelude::*;

use oxide_weather_core::{SurfaceRates, SurfaceState, WeatherField, WeatherIcon, WeatherOverrides, WeatherValues, engine_preset_path};

use crate::axes::{FORWARD, RIGHT, UP, look};
use crate::settings::{RenderInternal, RenderSettings, SkyMode};
use crate::weather::LevelWeather;

/// The sky of the level: time of day, sun position and weather. One per
/// level; if there are more, the first one applies.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct Sky {
    /// Time of day, from 0 to 24 (14.5 = half past two in the afternoon).
    pub time_of_day: f32,
    /// How many real minutes a whole day lasts while playing (0 = the hour
    /// stays still).
    pub day_length_minutes: f32,
    /// Latitude of the place, in degrees (positive to the north): how high the sun rises.
    pub latitude: f32,
    /// Day of the year, from 1 to 365: in summer the sun rises higher.
    pub day_of_year: f32,
    /// Where north is, in degrees around the vertical axis: 0 = +X (forward),
    /// 90 = +Y (right).
    pub north: f32,
    /// Light of the sun high in the sky, in lux.
    pub sun_illuminance: f32,
    /// The weather preset: `engine://weather/rain` or a `.oxweather` of the Content.
    pub weather: String,
    /// How many seconds it takes to go from one weather to another.
    pub weather_transition: f32,
    /// Where the wind of the engine's presets blows towards, in degrees around the
    /// vertical axis: 0 = +X (forward), 90 = +Y (right).
    #[reflect(default)]
    pub wind_direction: f32,
    /// Values pinned by hand whatever the preset says.
    #[reflect(default)]
    pub overrides: WeatherPins,
    /// What the weather leaves on the ground and how fast.
    #[reflect(default)]
    pub surface: SkySurface,
    /// A climate (`engine://climate/temperate` or a `.oxclimate`) that changes the
    /// preset by itself with the seasons; empty = off.
    #[reflect(default)]
    pub forecast: String,
    /// Days in a year of the level: fewer for games where a day lasts minutes.
    #[reflect(default = "default_days_per_year")]
    pub days_per_year: f32,
    /// The seed of gusts, lightning and forecast: the same seed gives the same weather.
    #[reflect(default)]
    pub weather_seed: u32,
    /// The particle effects of the weather; empty = the engine's.
    #[reflect(default)]
    pub effects: WeatherEffects,
    /// The sounds of the weather; empty = the engine's.
    #[reflect(default)]
    pub sounds: WeatherSounds,
    /// The exposure follows the sun (day, sunset, night) instead of
    /// that of the Render Settings.
    #[reflect(default = "default_true")]
    pub auto_exposure: bool,
}

fn default_true() -> bool {
    true
}

fn default_days_per_year() -> f32 {
    365.0
}

/// One value pinned by hand.
#[derive(Reflect, Clone, Copy, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct WeatherPin {
    pub pinned: bool,
    pub value: f32,
}

/// The wind pinned by hand: speed (m/s) and where it blows towards (degrees).
#[derive(Reflect, Clone, Copy, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct WindPin {
    pub pinned: bool,
    pub speed: f32,
    pub direction: f32,
}

/// The overrides by value of the Sky: "this preset, but no wind".
#[derive(Reflect, Clone, Copy, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct WeatherPins {
    pub cloud_coverage: WeatherPin,
    pub fog: WeatherPin,
    pub rain: WeatherPin,
    pub snow: WeatherPin,
    pub dust: WeatherPin,
    pub thunder: WeatherPin,
    pub wind: WindPin,
    pub gusts: WeatherPin,
}

impl WeatherPins {
    /// As the core's overrides.
    pub fn to_overrides(&self) -> WeatherOverrides {
        let pin = |p: &WeatherPin| p.pinned.then_some(p.value);
        WeatherOverrides {
            cloud_coverage: pin(&self.cloud_coverage),
            fog: pin(&self.fog),
            rain: pin(&self.rain),
            snow: pin(&self.snow),
            dust: pin(&self.dust),
            thunder: pin(&self.thunder),
            gusts: pin(&self.gusts),
            wind: self.wind.pinned.then(|| {
                let (sin, cos) = self.wind.direction.to_radians().sin_cos();
                [cos * self.wind.speed, sin * self.wind.speed]
            }),
        }
    }

    /// One pin by field.
    pub fn pin_mut(&mut self, field: WeatherField) -> Option<&mut WeatherPin> {
        match field {
            WeatherField::CloudCoverage => Some(&mut self.cloud_coverage),
            WeatherField::Fog => Some(&mut self.fog),
            WeatherField::Rain => Some(&mut self.rain),
            WeatherField::Snow => Some(&mut self.snow),
            WeatherField::Dust => Some(&mut self.dust),
            WeatherField::Thunder => Some(&mut self.thunder),
            WeatherField::Gusts => Some(&mut self.gusts),
            WeatherField::Wind => None,
        }
    }
}

/// Simulated: the ground gets wet and dries with the weather. Manual: the values below.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum SurfaceMode {
    #[default]
    Simulated,
    Manual,
}

/// The surface state of the Sky: how it is simulated, or the values pinned by hand.
#[derive(Reflect, Clone, Copy, PartialEq, Debug)]
#[reflect(Default, Clone, PartialEq)]
pub struct SkySurface {
    pub mode: SurfaceMode,
    /// Manual values (0–1): how wet, how many puddles, how much snow and dust.
    pub wetness: f32,
    pub puddles: f32,
    pub snow_cover: f32,
    pub dust_cover: f32,
    /// Seconds for a downpour to wet a dry ground.
    pub wet_time: f32,
    /// Seconds for a soaked ground to dry.
    pub dry_time: f32,
    /// Seconds for a heavy snowfall to whiten the ground.
    pub snow_time: f32,
    /// Seconds for the snow to melt under rain or sun.
    pub melt_time: f32,
}

impl Default for SkySurface {
    fn default() -> Self {
        let rates = SurfaceRates::default();
        Self {
            mode: SurfaceMode::Simulated,
            wetness: 0.0,
            puddles: 0.0,
            snow_cover: 0.0,
            dust_cover: 0.0,
            wet_time: rates.wet_time,
            dry_time: rates.dry_time,
            snow_time: rates.snow_time,
            melt_time: rates.melt_time,
        }
    }
}

impl SkySurface {
    pub fn rates(&self) -> SurfaceRates {
        SurfaceRates { wet_time: self.wet_time, dry_time: self.dry_time, snow_time: self.snow_time, melt_time: self.melt_time }
    }

    pub fn manual(&self) -> SurfaceState {
        SurfaceState { wetness: self.wetness, puddles: self.puddles, snow_cover: self.snow_cover, dust_cover: self.dust_cover }
    }
}

/// The particle effects of the weather (`.oxfx` of the Content); empty = the engine's.
#[derive(Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct WeatherEffects {
    pub rain_effect: String,
    pub splash_effect: String,
    pub snow_effect: String,
    pub dust_effect: String,
}

/// The sounds of the weather (clips of the Content); empty = the engine's.
#[derive(Reflect, Clone, PartialEq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub struct WeatherSounds {
    pub light_rain: String,
    pub rain: String,
    pub heavy_rain: String,
    pub rain_under_cover: String,
    pub wind: String,
    pub strong_wind: String,
    /// The blasts over the steady wind, as it gusts.
    pub gusts: String,
    pub blizzard: String,
    pub dust: String,
    pub thunder_near: String,
    pub thunder_far: String,
}

impl Default for Sky {
    fn default() -> Self {
        Self {
            time_of_day: 14.0,
            day_length_minutes: 0.0,
            // The Canary Islands.
            latitude: 28.0,
            day_of_year: 172.0,
            north: 0.0,
            sun_illuminance: 100_000.0,
            weather: engine_preset_path(WeatherIcon::PartlyCloudy),
            weather_transition: 10.0,
            wind_direction: 0.0,
            overrides: WeatherPins::default(),
            surface: SkySurface::default(),
            forecast: String::new(),
            days_per_year: 365.0,
            weather_seed: 0,
            effects: WeatherEffects::default(),
            sounds: WeatherSounds::default(),
            auto_exposure: true,
        }
    }
}

/// The sky layer over the rendering settings, computed every
/// frame from the [`Sky`] entity; `None` without a sky in the level.
#[derive(Resource, Default, Clone, Debug)]
pub struct SkyLayer(pub Option<SkyState>);

/// What the sky imposes on the cameras at this moment.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SkyState {
    pub weather: WeatherValues,
    /// The wind of this moment with its gust, m/s: what moves the clouds.
    pub wind_now: [f32; 2],
    /// The manual exposure that follows the sun (`None` = the scene's).
    pub exposure_ev100: Option<f32>,
}

impl From<WeatherValues> for SkyState {
    fn from(weather: WeatherValues) -> Self {
        Self { weather, wind_now: weather.wind, exposure_ev100: None }
    }
}

impl SkyState {
    /// The sky seen from a place with its own weather: its clouds and fog, and the
    /// exposure its clouds ask for. The clouds keep moving with the wind of the level.
    pub fn with_weather(self, weather: WeatherValues) -> Self {
        let clouds = |values: &WeatherValues| values.cloud_coverage.clamp(0.0, 1.0);
        // As in `daylight_ev100`: full clouds open the exposure by one stop.
        let exposure_ev100 = self.exposure_ev100.map(|ev| ev + clouds(&self.weather) - clouds(&weather));
        Self { weather, exposure_ev100, ..self }
    }
}

/// The layer that applies to a camera: none for the editor's Unlit and Wireframe
/// views, which deliberately turn off clouds, fog and exposure.
pub fn layer_for<'a>(layer: &'a SkyLayer, style: Option<&crate::view_style::ViewStyle>) -> &'a SkyLayer {
    static NONE: SkyLayer = SkyLayer(None);
    match style {
        Some(style) if *style != crate::view_style::ViewStyle::Lit => &NONE,
        _ => layer,
    }
}

/// The settings of a camera with the sky layer on top. Without
/// settings or sky: `None` (the camera stays as the game created it).
pub fn layered<'a>(base: Option<&'a RenderSettings>, layer: &SkyLayer) -> Option<Cow<'a, RenderSettings>> {
    let Some(state) = layer.0 else { return base.map(Cow::Borrowed) };
    let weather = state.weather;
    let mut s = base.cloned().unwrap_or_default();
    if let Some(ev100) = state.exposure_ev100 {
        // The light of the day, for the tone curve of this camera.
        s.exposure.ev100 = ev100 - crate::settings::daylight_opening(s.tonemapping);
    }
    s.sky.mode = SkyMode::Atmosphere;
    s.clouds.enabled = weather.cloud_coverage > 0.01;
    s.clouds.coverage = weather.cloud_coverage;
    // The clouds move with the weather's wind, faster at altitude.
    let wind = Vec2::from(state.wind_now);
    let speed = wind.length();
    if speed > 0.01 {
        s.clouds.wind_direction = wind / speed;
        s.clouds.wind_speed = speed * CLOUD_WIND_SCALE;
    }
    let fog_density = weather.fog * FOG_DENSITY + weather.dust * DUST_FOG_DENSITY;
    if fog_density > 0.0001 {
        let base_density = if s.height_fog.enabled { s.height_fog.density } else { 0.0 };
        s.height_fog.enabled = true;
        s.height_fog.density = base_density + fog_density;
        // The fog takes the colour of the dust.
        let dust = (weather.dust / (weather.dust + weather.fog + 1e-4)).clamp(0.0, 1.0);
        if dust > 0.0 {
            let base = s.height_fog.color.to_linear();
            let sand = Color::srgb(0.78, 0.62, 0.42).to_linear();
            s.height_fog.color = Color::LinearRgba(base.mix(&sand, dust));
        }
    }
    Some(Cow::Owned(s))
}

/// The extra height fog density of `fog` = 1 (a thick fog).
pub const FOG_DENSITY: f32 = 0.06;
/// The extra density of a full dust storm.
pub const DUST_FOG_DENSITY: f32 = 0.04;
/// How much faster than on the ground the wind moves the clouds.
pub const CLOUD_WIND_SCALE: f32 = 2.5;

/// Towards the sun, in the world: +Z up, north along +X turned by `north`
/// degrees, east on its right (+Y).
pub fn sun_direction(sky: &Sky) -> Vec3 {
    let latitude = sky.latitude.clamp(-90.0, 90.0).to_radians();
    // Declination of the sun: −23.44° at the winter solstice (21 December). A short
    // year of the level is stretched over a real one.
    let day = (sky.day_of_year - 1.0) * 365.0 / sky.days_per_year.max(1.0) + 1.0;
    let declination = (-23.44f32).to_radians() * (std::f32::consts::TAU * (day + 10.0) / 365.0).cos();
    // Hour angle: 15° per hour, zero at noon.
    let hour_angle = ((sky.time_of_day.rem_euclid(24.0) - 12.0) * 15.0).to_radians();
    let sin_elevation = latitude.sin() * declination.sin() + latitude.cos() * declination.cos() * hour_angle.cos();
    let elevation = sin_elevation.clamp(-1.0, 1.0).asin();
    // The azimuth, from north towards east.
    let azimuth = (-hour_angle.sin()).atan2(declination.tan() * latitude.cos() - latitude.sin() * hour_angle.cos());
    let rotation = Quat::from_rotation_z(sky.north.to_radians());
    let north = rotation * FORWARD;
    let east = rotation * RIGHT;
    (north * elevation.cos() * azimuth.cos() + east * elevation.cos() * azimuth.sin() + UP * elevation.sin()).normalize()
}

/// How much of the sun stays on: full above the horizon, off a little below
/// (the atmosphere already reddens and darkens it at sunset).
pub fn sun_visibility(direction: Vec3) -> f32 {
    let t = ((direction.z + 0.02) / 0.06).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The exposure (EV100) for the sun in `direction`: 13.6 with the sun high at
/// 100 000 lux, 10.5 on the horizon, 5 in the dead of night; a weaker sun or the
/// clouds open it a little. About one stop more open than the "sunny 16" rule:
/// that rule puts a grey card in the sun at middle grey, while a landscape is
/// mostly grass, leaves and shade, darker than the card, and a camera that meters
/// the whole frame opens up for them.
///
/// It is the exposure for a tone curve that shows the middle grey of the scene as it
/// is: [`layered`] opens it for the curve of each camera
/// ([`crate::settings::daylight_opening`]).
pub fn daylight_ev100(direction: Vec3, sun_illuminance: f32, cloud_coverage: f32) -> f32 {
    const CURVE: [(f32, f32); 5] = [(-12.0, 5.0), (-6.0, 8.0), (0.0, 10.5), (15.0, 13.2), (35.0, 13.6)];
    let elevation = direction.z.clamp(-1.0, 1.0).asin().to_degrees();
    let mut ev = CURVE[0].1;
    for pair in CURVE.windows(2) {
        let ((a, ev_a), (b, ev_b)) = (pair[0], pair[1]);
        if elevation >= a {
            ev = if elevation >= b { ev_b } else { ev_a + (ev_b - ev_a) * (elevation - a) / (b - a) };
        }
    }
    ev + (sun_illuminance.max(1.0) / 100_000.0).log2() - cloud_coverage.clamp(0.0, 1.0)
}

pub struct SkyPlugin;

impl Plugin for SkyPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Sky>()
            .init_resource::<SkyLayer>()
            .add_systems(
                PostUpdate,
                (advance_time.before(crate::weather::WeatherSystems::Resolve), update_sky.after(crate::weather::WeatherSystems::Resolve))
                    .before(TransformSystems::Propagate),
            );
    }
}

/// With a day of finite length, the hour advances with the game time.
fn advance_time(time: Res<Time<Virtual>>, mut skies: Query<&mut Sky>) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }
    for mut sky in &mut skies {
        if sky.day_length_minutes > 0.0 {
            let hours = dt / (sky.day_length_minutes * 60.0) * 24.0;
            let next = sky.time_of_day + hours;
            // Past midnight a new day starts, and the year turns with the days.
            let days = (next / 24.0).floor();
            if days >= 1.0 {
                let year = sky.days_per_year.max(1.0);
                sky.day_of_year = (sky.day_of_year - 1.0 + days).rem_euclid(year) + 1.0;
            }
            sky.time_of_day = next.rem_euclid(24.0);
        }
    }
}

/// The sun and the weather layer from the level's sky.
#[allow(clippy::type_complexity)]
pub(crate) fn update_sky(
    skies: Query<(Entity, &Sky)>,
    weather: Res<LevelWeather>,
    mut lights: Query<(Entity, &mut DirectionalLight, &mut Transform), Without<RenderInternal>>,
    mut layer: ResMut<SkyLayer>,
    mut sun: Local<Option<Entity>>,
) {
    let Some((_, sky)) = skies.iter().min_by_key(|(entity, _)| *entity) else {
        if layer.0.is_some() {
            layer.0 = None;
        }
        *sun = None;
        return;
    };

    // The weather of the level, already resolved by `crate::weather`.
    let current = weather.values;
    let direction = sun_direction(sky);
    let state = SkyState {
        weather: current,
        wind_now: weather.wind_now,
        exposure_ev100: sky.auto_exposure.then(|| daylight_ev100(direction, sky.sun_illuminance, current.cloud_coverage)),
    };
    if layer.0 != Some(state) {
        layer.0 = Some(state);
    }

    // The sun: the one already chosen, or the most intense directional light.
    if sun.is_none_or(|entity| lights.get(entity).is_err()) {
        *sun = lights.iter().max_by(|a, b| a.1.illuminance.total_cmp(&b.1.illuminance)).map(|(entity, ..)| entity);
    }
    let Some(entity) = *sun else { return };
    let Ok((_, mut light, mut transform)) = lights.get_mut(entity) else { return };
    // The light looks away from the sun, downwards.
    let rotation = look(-direction);
    if transform.rotation.angle_between(rotation) > 1e-5 {
        transform.rotation = rotation;
    }
    let illuminance = sky.sun_illuminance.max(0.0) * sun_visibility(direction);
    if (light.illuminance - illuminance).abs() > 1e-3 {
        light.illuminance = illuminance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ExposureMode;
    use crate::axes::DOWN;

    #[test]
    fn at_noon_in_summer_in_the_canaries_the_sun_is_high_in_the_south() {
        let sky = Sky { time_of_day: 12.0, day_of_year: 172.0, latitude: 28.0, ..default() };
        let d = sun_direction(&sky);
        // 90° − 28° + 23.44° ≈ 85° high, towards the south (−X).
        assert!((d.z.asin().to_degrees() - 85.4).abs() < 0.5, "{d}");
        assert!(d.x <= 1e-3, "{d}");
    }

    #[test]
    fn the_sun_rises_in_the_east_and_sets_in_the_west() {
        let morning = sun_direction(&Sky { time_of_day: 7.0, ..default() });
        let evening = sun_direction(&Sky { time_of_day: 17.0, ..default() });
        assert!(morning.y > 0.5 && evening.y < -0.5, "{morning} {evening}");
        let night = sun_direction(&Sky { time_of_day: 0.0, ..default() });
        assert!(night.z < 0.0);
        assert_eq!(sun_visibility(night), 0.0);
        assert_eq!(sun_visibility(UP), 1.0);
    }

    #[test]
    fn north_turns_the_path_of_the_sun() {
        let sky = Sky { time_of_day: 7.0, ..default() };
        let turned = Sky { north: 90.0, ..sky.clone() };
        let a = sun_direction(&sky);
        let b = sun_direction(&turned);
        assert!((a.z - b.z).abs() < 1e-5);
        // North on the right: what rose on the right now rises behind.
        assert!(b.distance(Vec3::new(-a.y, a.x, a.z)) < 1e-4, "{a} {b}");
    }

    #[test]
    fn layer_turns_on_sky_clouds_and_fog_without_touching_the_rest() {
        let mut base = RenderSettings::default();
        base.clouds.bottom_altitude = 2222.0;
        base.bloom.enabled = true;
        let foggy = |icon| oxide_weather_core::engine_preset(&engine_preset_path(icon)).unwrap().values(0.0);
        let layer = SkyLayer(Some(foggy(WeatherIcon::Foggy).into()));
        let s = layered(Some(&base), &layer).unwrap();
        assert_eq!(s.sky.mode, SkyMode::Atmosphere);
        assert!(s.clouds.enabled && s.height_fog.enabled);
        assert_eq!(s.clouds.bottom_altitude, 2222.0);
        assert!(s.bloom.enabled);
        // Clear: no clouds; without a sky the settings pass as they are.
        let clear = layered(Some(&base), &SkyLayer(Some(foggy(WeatherIcon::Clear).into()))).unwrap();
        assert!(!clear.clouds.enabled && !clear.height_fog.enabled);
        assert!(matches!(layered(Some(&base), &SkyLayer(None)), Some(Cow::Borrowed(_))));
        assert!(layered(None, &SkyLayer(None)).is_none());
        assert!(layered(None, &layer).is_some(), "the sky alone is enough");
        assert_eq!(s.exposure, base.exposure, "without automatic exposure the scene's exposure stays");
        let auto = SkyLayer(Some(SkyState { exposure_ev100: Some(14.0), ..foggy(WeatherIcon::Clear).into() }));
        // The light of the day as it is under a neutral tone curve, and a little more
        // open under the default one, which shows the middle grey darker.
        let mut neutral = base.clone();
        neutral.tonemapping = bevy::core_pipeline::tonemapping::Tonemapping::TonyMcMapface;
        let s = layered(Some(&neutral), &auto).unwrap();
        assert_eq!((s.exposure.mode, s.exposure.ev100), (ExposureMode::Manual, 14.0));
        let day = 14.0 - crate::settings::daylight_opening(base.tonemapping);
        assert!(day < 14.0);
        let s = layered(Some(&base), &auto).unwrap();
        assert_eq!((s.exposure.mode, s.exposure.ev100), (ExposureMode::Manual, day));
        // An eye that adapts starts from the light of the day.
        let mut eye = base.clone();
        eye.exposure.mode = ExposureMode::Auto;
        let s = layered(Some(&eye), &auto).unwrap();
        assert_eq!((s.exposure.mode, s.exposure.ev100), (ExposureMode::Auto, day));
    }

    #[test]
    fn exposure_follows_the_sun() {
        let noon = daylight_ev100(UP, 100_000.0, 0.0);
        let sunset = daylight_ev100(Vec3::new(1.0, 0.0, 0.0), 100_000.0, 0.0);
        let night = daylight_ev100(DOWN, 100_000.0, 0.0);
        assert!((noon - 13.6).abs() < 1e-4 && (sunset - 10.5).abs() < 1e-4 && (night - 5.0).abs() < 1e-4);
        assert!(daylight_ev100(UP, 50_000.0, 0.0) < noon);
        assert!(daylight_ev100(UP, 100_000.0, 1.0) < noon);
    }

    #[test]
    fn systems_have_compatible_access() {
        let mut world = World::new();
        let mut system = IntoSystem::into_system(update_sky);
        system.initialize(&mut world);
        let mut world = World::new();
        let mut system = IntoSystem::into_system(advance_time);
        system.initialize(&mut world);
    }
}
