use std::time::Duration;

use oxide_weather_core::{WeatherIcon, engine_preset_path};

use super::*;
use crate::sky::{SkySurface, SurfaceMode};

#[test]
fn systems_have_compatible_access() {
    IntoSystem::into_system(find_viewer).initialize(&mut World::new());
    IntoSystem::into_system(resolve_level_weather).initialize(&mut World::new());
    IntoSystem::into_system(strike_lightning).initialize(&mut World::new());
    IntoSystem::into_system(clear_strike_requests).initialize(&mut World::new());
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_resource::<MaterialClock>()
        .init_asset::<WeatherPresetAsset>()
        .init_asset::<ClimateAsset>()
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
        .add_systems(Update, (resolve_level_weather, zones::resolve_zone_weathers, zones::resolve_view_weather, strike_lightning, clear_strike_requests).chain());
    app
}

/// One frame of `seconds` of game time (the clocks are driven by hand).
fn step(app: &mut App, seconds: f32) {
    let delta = Duration::from_secs_f32(seconds);
    {
        let mut clock = app.world_mut().resource_mut::<MaterialClock>();
        clock.delta = delta;
        clock.elapsed += delta;
    }
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(delta));
    app.update();
}

fn level(app: &App) -> &LevelWeather {
    app.world().resource::<LevelWeather>()
}

#[test]
fn an_engine_preset_becomes_the_values_of_the_level() {
    let mut app = app();
    step(&mut app, 0.0);
    assert!(!level(&app).active, "no Sky, no weather");
    app.world_mut().spawn(Sky { weather: engine_preset_path(WeatherIcon::Rain), wind_direction: 90.0, ..default() });
    step(&mut app, 0.016);
    let w = level(&app);
    assert!(w.active);
    assert_eq!(w.values.rain, 0.6);
    assert_eq!(w.preset_name, "Rain");
    assert!(w.values.wind[0].abs() < 1e-4 && (w.values.wind[1] - 8.0).abs() < 1e-4, "the Sky turns the wind: {:?}", w.values.wind);
}

#[test]
fn a_change_of_preset_fades_over_the_transition() {
    let mut app = app();
    let sky = app.world_mut().spawn(Sky { weather: engine_preset_path(WeatherIcon::Clear), weather_transition: 10.0, ..default() }).id();
    step(&mut app, 0.1);
    app.world_mut().get_mut::<Sky>(sky).unwrap().weather = engine_preset_path(WeatherIcon::Rain);
    // Messages last two frames: collect them as they come.
    let (mut changes, mut rain) = (Vec::new(), Vec::new());
    let mut run = |app: &mut App, seconds: f32| {
        step(app, seconds);
        changes.extend(app.world_mut().resource_mut::<Messages<WeatherChanged>>().drain());
        rain.extend(app.world_mut().resource_mut::<Messages<PrecipitationChanged>>().drain());
    };
    run(&mut app, 0.0);
    for _ in 0..50 {
        run(&mut app, 0.1);
    }
    let half = level(&app).values.rain;
    assert!((half - 0.3).abs() < 0.02, "half way after 5 s: {half}");
    for _ in 0..60 {
        run(&mut app, 0.1);
    }
    assert_eq!(level(&app).values.rain, 0.6);
    assert_eq!(level(&app).transition, 1.0);
    assert!(changes.iter().any(|c| c.to.ends_with("rain")));
    assert!(rain.contains(&PrecipitationChanged::RainStarted));
}

#[test]
fn with_the_game_paused_the_change_is_immediate() {
    let mut app = app();
    let sky = app.world_mut().spawn(Sky { weather: engine_preset_path(WeatherIcon::Clear), weather_transition: 30.0, ..default() }).id();
    step(&mut app, 0.1);
    app.world_mut().resource_mut::<Time<Virtual>>().pause();
    app.world_mut().get_mut::<Sky>(sky).unwrap().weather = engine_preset_path(WeatherIcon::Snow);
    step(&mut app, 0.1);
    assert_eq!(level(&app).values.snow, 0.6);
}

#[test]
fn pins_of_the_sky_and_of_gameplay_win_over_the_preset() {
    let mut app = app();
    let mut sky = Sky { weather: engine_preset_path(WeatherIcon::Thunderstorm), ..default() };
    sky.overrides.wind.pinned = true;
    sky.overrides.rain = crate::sky::WeatherPin { pinned: true, value: 0.2 };
    app.world_mut().spawn(sky);
    step(&mut app, 0.1);
    assert_eq!(level(&app).values.wind_speed(), 0.0, "this preset, but no wind");
    assert_eq!(level(&app).values.rain, 0.2);
    assert!(level(&app).pinned_by_sky.contains(&"rain"));
    app.world_mut().resource_mut::<WeatherControl>().pins.rain = Some(0.9);
    step(&mut app, 0.1);
    assert_eq!(level(&app).values.rain, 0.9);
    // The editor's preview shows the preset alone, and leaves the level as it is.
    app.world_mut().resource_mut::<WeatherPreview>().0 = Some(engine_preset_path(WeatherIcon::Blizzard));
    step(&mut app, 0.1);
    assert_eq!(level(&app).values.snow, 1.0);
    assert_eq!(level(&app).values.rain, 0.0);
}

#[test]
fn the_surface_is_simulated_or_manual() {
    let mut app = app();
    let sky = app.world_mut().spawn(Sky { weather: engine_preset_path(WeatherIcon::Thunderstorm), time_of_day: 0.0, ..default() }).id();
    for _ in 0..60 {
        step(&mut app, 0.5);
    }
    let wet = level(&app).surface.wetness;
    assert!(wet > 0.4, "{wet}");
    app.world_mut().get_mut::<Sky>(sky).unwrap().surface = SkySurface { mode: SurfaceMode::Manual, snow_cover: 0.7, ..default() };
    step(&mut app, 0.1);
    assert_eq!(level(&app).surface.snow_cover, 0.7);
    assert_eq!(level(&app).surface.wetness, 0.0);
}

#[test]
fn lightning_follows_the_schedule_and_gameplay() {
    let mut app = app();
    app.world_mut().spawn(Sky { weather: engine_preset_path(WeatherIcon::Thunderstorm), ..default() });
    // Messages last two frames: count them as they come.
    let mut count = 0;
    for _ in 0..600 {
        step(&mut app, 0.1);
        count += app.world_mut().resource_mut::<Messages<LightningStrike>>().drain().count();
    }
    assert!(count >= 3, "{count} strikes in a minute of thunderstorm");
    app.world_mut().resource_mut::<WeatherControl>().strikes.push(Vec3::new(10.0, 0.0, 0.0));
    step(&mut app, 0.01);
    let asked: Vec<_> = app.world_mut().resource_mut::<Messages<LightningStrike>>().drain().collect();
    assert!(asked.iter().any(|s| s.position == Vec3::new(10.0, 0.0, 0.0)));
    assert!(app.world().resource::<WeatherControl>().strikes.is_empty());
}

#[test]
fn a_forecast_picks_presets_of_its_climate() {
    let mut app = app();
    app.world_mut().spawn(Sky { forecast: "engine://climate/arctic".into(), day_of_year: 15.0, latitude: 70.0, ..default() });
    step(&mut app, 0.1);
    let w = level(&app);
    assert_eq!(w.season, Some(Season::Winter));
    let climate = engine_climate("arctic").unwrap();
    assert!(climate.winter.weather.iter().any(|e| e.preset == w.preset), "{}", w.preset);
    assert!(w.temperature < 0.0);
}
