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
//! - **Weather**: a preset ([`Weather`]) decides cloud coverage and extra
//!   fog; changing preset fades over `weather_transition` seconds.
//! - **Layer**: the sky does not write into the scene's [`RenderSettings`]. It
//!   computes a layer ([`SkyLayer`]) that is put over the resolved
//!   settings of each camera ([`layered`]): physical sky on, clouds and
//!   height fog with the weather; the rest (shape of the clouds, colors,
//!   post-processing) stays that of the Render Settings.
//! - **Exposure**: with `auto_exposure` (on by default) the exposure
//!   follows the sun as a photographer would: as outdoors by day, more open
//!   at sunset and at night, a little more open with an overcast sky. Without it, the one of
//!   the Render Settings applies.

use std::borrow::Cow;

use bevy::light::DirectionalLight;
use bevy::prelude::*;

use crate::axes::{FORWARD, RIGHT, UP, look};
use crate::settings::{ExposureMode, RenderInternal, RenderSettings, SkyMode};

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
    /// The weather.
    pub weather: Weather,
    /// How many seconds it takes to go from one weather to another.
    pub weather_transition: f32,
    /// The exposure follows the sun (day, sunset, night) instead of
    /// that of the Render Settings.
    #[reflect(default = "default_true")]
    pub auto_exposure: bool,
}

fn default_true() -> bool {
    true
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
            weather: Weather::PartlyCloudy,
            weather_transition: 10.0,
            auto_exposure: true,
        }
    }
}

/// The weather presets.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum Weather {
    /// Clear: no clouds.
    Clear,
    /// A few cumulus.
    #[default]
    PartlyCloudy,
    /// Cloudy: half the sky covered.
    Cloudy,
    /// Overcast: almost all the sky, flat light.
    Overcast,
    /// Low fog under a cloudy sky.
    Foggy,
}

/// The values the weather decides, those that fade from one preset to another.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WeatherValues {
    /// Cloud coverage (0 = clear).
    pub cloud_coverage: f32,
    /// Extra height fog density compared with the scene.
    pub fog_density: f32,
}

impl Weather {
    pub fn values(self) -> WeatherValues {
        let (cloud_coverage, fog_density) = match self {
            Self::Clear => (0.0, 0.0),
            Self::PartlyCloudy => (0.3, 0.0),
            Self::Cloudy => (0.55, 0.0),
            Self::Overcast => (0.92, 0.004),
            Self::Foggy => (0.6, 0.06),
        };
        WeatherValues { cloud_coverage, fog_density }
    }
}

impl WeatherValues {
    fn lerp(self, to: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            cloud_coverage: self.cloud_coverage + (to.cloud_coverage - self.cloud_coverage) * t,
            fog_density: self.fog_density + (to.fog_density - self.fog_density) * t,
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
    /// The manual exposure that follows the sun (`None` = the scene's).
    pub exposure_ev100: Option<f32>,
}

impl From<WeatherValues> for SkyState {
    fn from(weather: WeatherValues) -> Self {
        Self { weather, exposure_ev100: None }
    }
}

/// The weather transition in progress.
#[derive(Default)]
pub(crate) struct Transition {
    from: Option<WeatherValues>,
    to: Option<Weather>,
    elapsed: f32,
    current: Option<WeatherValues>,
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
        s.exposure.mode = ExposureMode::Manual;
        s.exposure.ev100 = ev100;
    }
    s.sky.mode = SkyMode::Atmosphere;
    s.clouds.enabled = weather.cloud_coverage > 0.01;
    s.clouds.coverage = weather.cloud_coverage;
    if weather.fog_density > 0.0001 {
        let base_density = if s.height_fog.enabled { s.height_fog.density } else { 0.0 };
        s.height_fog.enabled = true;
        s.height_fog.density = base_density + weather.fog_density;
    }
    Some(Cow::Owned(s))
}

/// Towards the sun, in the world: +Z up, north along +X turned by `north`
/// degrees, east on its right (+Y).
pub fn sun_direction(sky: &Sky) -> Vec3 {
    let latitude = sky.latitude.clamp(-90.0, 90.0).to_radians();
    // Declination of the sun: −23.44° at the winter solstice (21 December).
    let declination = (-23.44f32).to_radians() * (std::f32::consts::TAU * (sky.day_of_year + 10.0) / 365.0).cos();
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

/// The exposure (EV100) for the sun in `direction`: 14.5 with the sun high at
/// 100 000 lux (the "sunny 16" rule), 11 on the horizon, 5 in the dead of
/// night; a weaker sun or the clouds open it a little.
pub fn daylight_ev100(direction: Vec3, sun_illuminance: f32, cloud_coverage: f32) -> f32 {
    const CURVE: [(f32, f32); 5] = [(-12.0, 5.0), (-6.0, 8.0), (0.0, 11.0), (15.0, 14.0), (35.0, 14.5)];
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
            .add_systems(PostUpdate, (advance_time, update_sky).chain().before(TransformSystems::Propagate));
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
            sky.time_of_day = (sky.time_of_day + hours).rem_euclid(24.0);
        }
    }
}

/// The sun and the weather layer from the level's sky.
#[allow(clippy::type_complexity)]
pub(crate) fn update_sky(
    time: Res<Time<Virtual>>,
    skies: Query<(Entity, &Sky)>,
    mut lights: Query<(Entity, &mut DirectionalLight, &mut Transform), Without<RenderInternal>>,
    mut layer: ResMut<SkyLayer>,
    mut transition: Local<Transition>,
    mut sun: Local<Option<Entity>>,
) {
    let Some((_, sky)) = skies.iter().min_by_key(|(entity, _)| *entity) else {
        if layer.0.is_some() {
            layer.0 = None;
        }
        *transition = Transition::default();
        *sun = None;
        return;
    };

    // The weather: from the current value to the new preset. With the game stopped (editor
    // outside Play) the change is immediate.
    if transition.to != Some(sky.weather) {
        transition.from = transition.current;
        transition.to = Some(sky.weather);
        transition.elapsed = 0.0;
    }
    transition.elapsed += time.delta_secs();
    let target = sky.weather.values();
    let instant = time.is_paused() || sky.weather_transition <= 0.0;
    let current = match transition.from {
        Some(from) if !instant => from.lerp(target, transition.elapsed / sky.weather_transition),
        _ => target,
    };
    transition.current = Some(current);
    let direction = sun_direction(sky);
    let state = SkyState {
        weather: current,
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
        let layer = SkyLayer(Some(Weather::Foggy.values().into()));
        let s = layered(Some(&base), &layer).unwrap();
        assert_eq!(s.sky.mode, SkyMode::Atmosphere);
        assert!(s.clouds.enabled && s.height_fog.enabled);
        assert_eq!(s.clouds.bottom_altitude, 2222.0);
        assert!(s.bloom.enabled);
        // Clear: no clouds; without a sky the settings pass as they are.
        let clear = layered(Some(&base), &SkyLayer(Some(Weather::Clear.values().into()))).unwrap();
        assert!(!clear.clouds.enabled && !clear.height_fog.enabled);
        assert!(matches!(layered(Some(&base), &SkyLayer(None)), Some(Cow::Borrowed(_))));
        assert!(layered(None, &SkyLayer(None)).is_none());
        assert!(layered(None, &layer).is_some(), "the sky alone is enough");
        assert_eq!(s.exposure, base.exposure, "without automatic exposure the scene's exposure stays");
        let auto = SkyLayer(Some(SkyState { weather: Weather::Clear.values(), exposure_ev100: Some(14.0) }));
        let s = layered(Some(&base), &auto).unwrap();
        assert_eq!((s.exposure.mode, s.exposure.ev100), (ExposureMode::Manual, 14.0));
    }

    #[test]
    fn exposure_follows_the_sun() {
        let noon = daylight_ev100(UP, 100_000.0, 0.0);
        let sunset = daylight_ev100(Vec3::new(1.0, 0.0, 0.0), 100_000.0, 0.0);
        let night = daylight_ev100(DOWN, 100_000.0, 0.0);
        assert!((noon - 14.5).abs() < 1e-4 && (sunset - 11.0).abs() < 1e-4 && (night - 5.0).abs() < 1e-4);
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
