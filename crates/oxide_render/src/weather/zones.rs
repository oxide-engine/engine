//! The weather of a place: the level's weather with the zones on top
//! (`docs/zones.md`, `docs/weather.md`).
//!
//! A zone overrides weather values one by one (`Weather.rain`), the state of the
//! surfaces (`Weather.snow_cover`), or all the values with a preset
//! (`Weather.preset`), which stands for the numbers of that preset: each of them fades
//! by the weight of the zone, and a value the zone also sets by itself wins.
//!
//! What every zone wants is worked out once per frame ([`ZoneWeathers`]), together with
//! its own state of the surfaces: a zone that changes rain, snow or dust wets and
//! whitens its ground from the start of the level, so walking into a storm finds the
//! ground already soaked. Then the weather at any position is a blend of a few numbers
//! ([`WeatherAt`]): the cameras' sky, the sounds at the listener, "is it raining on this
//! actor?" in a game.
//!
//! [`ViewWeather`] is the weather where the main camera is: what is drawn and heard
//! around it. The sea and the events of the weather follow the level ([`LevelWeather`]).

use bevy::ecs::system::SystemParam;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use oxide_weather_core::{SurfaceState, WeatherField, WeatherValues, gust, step_surface};
use oxide_zones::{Zone, ZoneValue, Zones, blend_numbers, path_in};

use super::{LevelWeather, WeatherPreset, WeatherPresetAsset, WeatherPreview, WeatherViewer};
use crate::material_graph::clock::MaterialClock;
use crate::sky::{Sky, SurfaceMode};

/// How the overrides of a zone call the weather: `Weather.rain`.
pub const ZONE_TARGET: &str = "Weather";
/// The override that stands for all the values: the path of a preset.
pub const PRESET_FIELD: &str = "Weather.preset";

/// What a zone can change of the weather, as the editor lists it (with the preset,
/// which is not a value).
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default)]
pub struct WeatherZoneTarget {
    pub cloud_coverage: f32,
    pub fog: f32,
    pub rain: f32,
    pub snow: f32,
    pub dust: f32,
    pub thunder: f32,
    /// The steady wind, m/s (X forward, Y right).
    pub wind: Vec2,
    pub gusts: f32,
    pub wetness: f32,
    pub puddles: f32,
    pub snow_cover: f32,
    pub dust_cover: f32,
}

impl WeatherZoneTarget {
    pub fn new(values: &WeatherValues, surface: &SurfaceState) -> Self {
        Self {
            cloud_coverage: values.cloud_coverage,
            fog: values.fog,
            rain: values.rain,
            snow: values.snow,
            dust: values.dust,
            thunder: values.thunder,
            wind: Vec2::from(values.wind),
            gusts: values.gusts,
            wetness: surface.wetness,
            puddles: surface.puddles,
            snow_cover: surface.snow_cover,
            dust_cover: surface.dust_cover,
        }
    }
}

/// The state of the surfaces, by name: the overrides of [`SurfaceState`].
const SURFACE_FIELDS: [&str; 4] = ["wetness", "puddles", "snow_cover", "dust_cover"];

fn surface_array(s: &SurfaceState) -> [f32; 4] {
    [s.wetness, s.puddles, s.snow_cover, s.dust_cover]
}

fn surface_from(v: [f32; 4]) -> SurfaceState {
    SurfaceState { wetness: v[0], puddles: v[1], snow_cover: v[2], dust_cover: v[3] }
}

/// The weather one zone wants at its full weight.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZoneWeather {
    pub values: WeatherValues,
    /// Which values the zone sets, in the order of [`WeatherField::ALL`].
    sets: [bool; 8],
    pub surface: SurfaceState,
    /// Which parts of the surface state are the zone's own.
    sets_surface: [bool; 4],
    /// What the weather of the zone has left on its ground so far.
    simulated: SurfaceState,
}

impl ZoneWeather {
    fn any(&self) -> bool {
        self.sets.contains(&true) || self.sets_surface.contains(&true)
    }
}

/// What the zones of the level want of the weather, this frame.
#[derive(Resource, Clone, Debug, Default)]
pub struct ZoneWeathers(pub HashMap<Entity, ZoneWeather>);

/// The weather where the main camera is. The same as the level's without zones.
#[derive(Resource, Clone, Debug, Default, Deref, DerefMut)]
pub struct ViewWeather(pub LevelWeather);

/// The weather at any position of the level.
#[derive(SystemParam)]
pub struct WeatherAt<'w, 's> {
    zones: Zones<'w, 's>,
    level: Option<Res<'w, LevelWeather>>,
    weathers: Option<Res<'w, ZoneWeathers>>,
}

impl WeatherAt<'_, '_> {
    /// No zone changes the weather: it is the level's everywhere.
    pub fn is_uniform(&self) -> bool {
        self.weathers.as_ref().is_none_or(|w| w.0.is_empty())
    }

    /// The values and the state of the surfaces at `position`.
    pub fn resolve(&self, position: Vec3) -> (WeatherValues, SurfaceState) {
        let (values, surface) = self.level.as_ref().map_or_else(Default::default, |level| (level.values, level.surface));
        let Some(weathers) = self.weathers.as_ref().filter(|w| !w.0.is_empty()) else { return (values, surface) };
        let here: Vec<(f32, &ZoneWeather)> =
            self.zones.weights(position).into_iter().filter_map(|(zone, weight)| Some((weight, weathers.0.get(&zone)?))).collect();
        blend(values, surface, &here)
    }
}

/// The level's weather with what the zones want, each value by the weight of the zones
/// that set it.
fn blend(mut values: WeatherValues, surface: SurfaceState, zones: &[(f32, &ZoneWeather)]) -> (WeatherValues, SurfaceState) {
    if zones.is_empty() {
        return (values, surface);
    }
    for (index, field) in WeatherField::ALL.into_iter().enumerate() {
        let setting = zones.iter().filter(|(_, zone)| zone.sets[index]);
        if field == WeatherField::Wind {
            let wanted: Vec<(f32, [f32; 2])> = setting.map(|(weight, zone)| (*weight, zone.values.wind)).collect();
            values.wind = blend_numbers(values.wind, &wanted);
        } else {
            let wanted: Vec<(f32, [f32; 1])> = setting.map(|(weight, zone)| (*weight, [zone.values.get(field)])).collect();
            if !wanted.is_empty() {
                values.set(field, blend_numbers([values.get(field)], &wanted)[0]);
            }
        }
    }
    let mut state = surface_array(&surface);
    for (index, value) in state.iter_mut().enumerate() {
        let wanted: Vec<(f32, [f32; 1])> =
            zones.iter().filter(|(_, zone)| zone.sets_surface[index]).map(|(weight, zone)| (*weight, [surface_array(&zone.surface)[index]])).collect();
        *value = blend_numbers([*value], &wanted)[0];
    }
    (values, surface_from(state))
}

/// What a zone asks for, without its ground: the preset first, then the values it sets
/// itself. `preset` finds one by path, `None` while it loads.
fn wanted(zone: &Zone, level: &LevelWeather, wind_direction: f32, preset: &mut impl FnMut(&str) -> Option<WeatherPreset>) -> ZoneWeather {
    let mut out = ZoneWeather { values: level.values, surface: level.surface, ..default() };
    for o in zone.overrides.iter().filter(|o| o.field == PRESET_FIELD) {
        if let ZoneValue::Choice(path) = &o.value
            && let Some(preset) = preset(path)
        {
            out.values = preset.values(wind_direction);
            out.sets = [true; 8];
        }
    }
    let mut surface = surface_array(&out.surface);
    for o in &zone.overrides {
        let Some(path) = path_in(ZONE_TARGET, &o.field) else { continue };
        if let Some(index) = SURFACE_FIELDS.iter().position(|name| *name == path) {
            if let ZoneValue::Number(value) = o.value {
                surface[index] = value.clamp(0.0, 1.0);
                out.sets_surface[index] = true;
            }
            continue;
        }
        let Some(index) = WeatherField::ALL.iter().position(|field| field.name() == path) else { continue };
        match (&o.value, WeatherField::ALL[index]) {
            (ZoneValue::Vector(wind), WeatherField::Wind) => out.values.wind = [wind.x, wind.y],
            (ZoneValue::Number(value), field) => out.values.set(field, *value),
            _ => continue,
        }
        out.sets[index] = true;
    }
    out.surface = surface_from(surface);
    out
}

/// Whether the zone changes what falls on its ground.
fn rains_by_itself(zone: &ZoneWeather) -> bool {
    WeatherField::ALL.iter().zip(zone.sets).any(|(field, set)| set && matches!(field, WeatherField::Rain | WeatherField::Snow | WeatherField::Dust))
}

/// What every zone wants, and one step of its ground.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_zone_weathers(
    zones: Query<(Entity, &Zone)>,
    skies: Query<(Entity, &Sky)>,
    level: Res<LevelWeather>,
    preview: Res<WeatherPreview>,
    clock: Res<MaterialClock>,
    assets: Res<AssetServer>,
    files: Res<Assets<WeatherPresetAsset>>,
    mut handles: Local<HashMap<String, Handle<WeatherPresetAsset>>>,
    mut weathers: ResMut<ZoneWeathers>,
) {
    let sky = skies.iter().min_by_key(|(entity, _)| *entity).map(|(_, sky)| sky);
    // Preview Weather shows one preset everywhere.
    let Some(sky) = sky.filter(|_| level.active && preview.0.is_none()) else {
        if !weathers.0.is_empty() {
            weathers.0.clear();
        }
        return;
    };
    let mut preset = |path: &str| {
        if oxide_weather_core::is_engine_preset(path) {
            return oxide_weather_core::engine_preset(path);
        }
        if path.is_empty() {
            return None;
        }
        let handle = handles.entry(path.to_owned()).or_insert_with(|| assets.load(path.to_owned()));
        files.get(&*handle).map(|asset| asset.0.clone())
    };
    let before = std::mem::take(&mut weathers.bypass_change_detection().0);
    for (entity, zone) in &zones {
        let mut own = wanted(zone, &level, sky.wind_direction, &mut preset);
        if sky.surface.mode == SurfaceMode::Simulated && rains_by_itself(&own) {
            // Its ground starts as the level's and goes its own way.
            let start = before.get(&entity).filter(|b| rains_by_itself(b)).map_or(level.surface, |b| b.simulated);
            own.simulated = step_surface(start, &own.values, &sky.surface.rates(), level.sun, clock.delta.as_secs_f32());
            let simulated = surface_array(&own.simulated);
            let mut surface = surface_array(&own.surface);
            for index in 0..4 {
                if !own.sets_surface[index] {
                    surface[index] = simulated[index];
                    own.sets_surface[index] = true;
                }
            }
            own.surface = surface_from(surface);
        }
        if own.any() {
            weathers.0.insert(entity, own);
        }
    }
}

/// The weather at the main camera.
pub(super) fn resolve_view_weather(at: WeatherAt, level: Res<LevelWeather>, viewer: Res<WeatherViewer>, mut view: ResMut<ViewWeather>) {
    let mut here = level.clone();
    if level.active && !at.is_uniform() {
        let (values, surface) = at.resolve(viewer.position);
        here.surface = surface;
        if values != level.values {
            here.values = values;
            here.gust = gust(level.time, level.seed, values.gusts);
            here.wind_now = [values.wind[0] * here.gust, values.wind[1] * here.gust];
        }
    }
    view.0 = here;
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use oxide_zones::{ZoneOverride, ZoneSphere};

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(resolve_zone_weathers).initialize(&mut World::new());
        IntoSystem::into_system(resolve_view_weather).initialize(&mut World::new());
    }

    fn world(zone: Vec<ZoneOverride>) -> World {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<WeatherPresetAsset>();
        let mut world = std::mem::take(app.world_mut());
        let mut level = LevelWeather { active: true, ..default() };
        level.values = oxide_weather_core::engine_preset("clear").unwrap().values(0.0);
        world.insert_resource(level);
        world.init_resource::<WeatherPreview>();
        world.init_resource::<WeatherViewer>();
        world.init_resource::<ViewWeather>();
        world.init_resource::<ZoneWeathers>();
        world.insert_resource(MaterialClock { delta: std::time::Duration::from_millis(250), ..default() });
        world.spawn(Sky { wind_direction: 90.0, ..default() });
        let at = Transform::from_xyz(100.0, 0.0, 0.0);
        world.spawn((ZoneSphere { radius: 10.0, ..default() }, Zone { strength: 1.0, overrides: zone }, at, GlobalTransform::from(at)));
        world
    }

    fn at(world: &mut World, position: Vec3) -> (WeatherValues, SurfaceState) {
        world.run_system_once(move |weather: WeatherAt| weather.resolve(position)).unwrap()
    }

    const CENTER: Vec3 = Vec3::new(100.0, 0.0, 0.0);
    const HALFWAY: Vec3 = Vec3::new(105.0, 0.0, 0.0);

    #[test]
    fn a_preset_fades_in_number_by_number_and_a_value_of_the_zone_wins() {
        let mut world = world(vec![
            ZoneOverride::new("Weather.rain", ZoneValue::Number(0.2)),
            ZoneOverride::new(PRESET_FIELD, ZoneValue::Choice("engine://weather/thunderstorm".into())),
        ]);
        world.run_system_once(resolve_zone_weathers).unwrap();
        let (outside, _) = at(&mut world, Vec3::ZERO);
        assert_eq!(outside, world.resource::<LevelWeather>().values);
        let (inside, _) = at(&mut world, CENTER);
        assert_eq!((inside.rain, inside.thunder, inside.cloud_coverage), (0.2, 0.8, 1.0));
        assert!((inside.wind[1] - 16.0).abs() < 1e-3, "the Sky turns the wind of the preset: {:?}", inside.wind);
        let (halfway, _) = at(&mut world, HALFWAY);
        assert!((halfway.thunder - 0.4).abs() < 1e-5 && (halfway.rain - 0.1).abs() < 1e-5, "{halfway:?}");
    }

    #[test]
    fn the_ground_of_a_rainy_zone_is_wet_before_the_camera_arrives() {
        let mut world = world(vec![ZoneOverride::new("Weather.rain", ZoneValue::Number(1.0))]);
        for _ in 0..240 {
            world.run_system_once(resolve_zone_weathers).unwrap();
        }
        let (_, ground) = at(&mut world, CENTER);
        assert!(ground.wetness > 0.95, "{ground:?}");
        assert_eq!(at(&mut world, Vec3::ZERO).1, SurfaceState::default(), "the level is dry");
        let (_, edge) = at(&mut world, HALFWAY);
        assert!((edge.wetness - ground.wetness * 0.5).abs() < 1e-4);
    }

    #[test]
    fn a_zone_can_set_the_ground_by_itself() {
        let mut world = world(vec![ZoneOverride::new("Weather.snow_cover", ZoneValue::Number(0.8))]);
        world.run_system_once(resolve_zone_weathers).unwrap();
        let (values, ground) = at(&mut world, CENTER);
        assert_eq!((values.snow, ground.snow_cover, ground.wetness), (0.0, 0.8, 0.0));
    }

    #[test]
    fn the_view_takes_the_weather_of_its_place_and_the_preview_turns_zones_off() {
        let mut world = world(vec![ZoneOverride::new(PRESET_FIELD, ZoneValue::Choice("engine://weather/snow".into()))]);
        world.resource_mut::<WeatherViewer>().position = CENTER;
        world.run_system_once(resolve_zone_weathers).unwrap();
        world.run_system_once(resolve_view_weather).unwrap();
        assert_eq!(world.resource::<ViewWeather>().values.snow, 0.6);
        assert_eq!(world.resource::<LevelWeather>().values.snow, 0.0, "the level keeps its own");
        world.resource_mut::<WeatherPreview>().0 = Some("engine://weather/clear".into());
        world.run_system_once(resolve_zone_weathers).unwrap();
        world.run_system_once(resolve_view_weather).unwrap();
        assert_eq!(world.resource::<ViewWeather>().values.snow, 0.0);
    }

    #[test]
    fn another_target_is_not_weather() {
        let mut world = world(vec![ZoneOverride::new("RenderSettings.height_fog.density", ZoneValue::Number(1.0))]);
        world.run_system_once(resolve_zone_weathers).unwrap();
        assert!(world.resource::<ZoneWeathers>().0.is_empty());
        // Every value of the catalog is one the zones understand.
        for field in oxide_zones::overridable(ZONE_TARGET, &WeatherZoneTarget::default()) {
            let path = path_in(ZONE_TARGET, &field.field).unwrap();
            assert!(SURFACE_FIELDS.contains(&path) || WeatherField::ALL.iter().any(|f| f.name() == path), "{path}");
        }
    }
}
