//! The weather on the editor link (`oxide.weather.*`) and its sounds
//! ([docs/weather.md](../../../docs/weather.md)).
//!
//! The values are resolved in `oxide_render::weather`; here they become what the
//! control API answers and asks, and the loops of the **Weather** bus: rain crossfaded
//! by `rain`, wind by its speed with the gusts, blizzard and dust winds, thunder delayed
//! by the distance of the strike. Under a roof the rain is heard from inside and the wind
//! fades. What sounds is the weather where the camera is, zones included. The clips are
//! those of the Sky (`sounds.*`), or the engine's (`oxide_audio::weather_clips`).

use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::weather::{ChangeParams, ForecastParams, ForecastReply, ForecastStretch, PinParams, PreviewParams, StateParams, StrikeParams, WeatherHere, WeatherState};
use oxide_remote::{OxideRemotePlugin, parse_params};
use oxide_render::sky::Sky;
use oxide_render::weather::{LevelWeather, RecentStrikes, WeatherAt, WeatherControl, WeatherCover, WeatherPreview, WeatherViewer, level_hours};
use serde_json::Value;

pub fn register(remote: OxideRemotePlugin) -> OxideRemotePlugin {
    use oxide_protocol::weather::methods;
    remote
        .with_method(methods::STATE, state_method)
        .with_method(methods::CHANGE, change_method)
        .with_method(methods::PIN, pin_method)
        .with_method(methods::STRIKE, strike_method)
        .with_method(methods::FORECAST, forecast_method)
        .with_method(methods::PREVIEW, preview_method)
}

pub fn plugin(app: &mut App) {
    #[cfg(feature = "audio")]
    sounds::build(app);
    let _ = app;
}

fn first_sky<'a>(skies: &'a Query<(Entity, &Sky)>) -> Option<(Entity, &'a Sky)> {
    skies.iter().min_by_key(|(entity, _)| *entity)
}

/// `oxide.weather.state`.
fn state_method(
    In(params): In<Option<Value>>,
    weather: Res<LevelWeather>,
    at: WeatherAt,
    cover: Res<WeatherCover>,
    control: Res<WeatherControl>,
    preview: Res<WeatherPreview>,
    viewer: Res<WeatherViewer>,
    recent: Res<RecentStrikes>,
    skies: Query<(Entity, &Sky)>,
) -> BrpResult {
    let params: StateParams = parse_params(params.or(Some(serde_json::json!({}))))?;
    let position = params.position.map_or(viewer.position, Vec3::from);
    let (values, surface) = at.resolve(position);
    let zoned = values != weather.values || surface != weather.surface;
    let state = WeatherState {
        active: weather.active,
        sky: first_sky(&skies).map(|(entity, _)| entity.to_bits()),
        preset: weather.preset.clone(),
        preset_name: weather.preset_name.clone(),
        transition: weather.transition,
        values: weather.values,
        surface: weather.surface,
        wind_now: weather.wind_now,
        gust: weather.gust,
        pinned_by_sky: weather.pinned_by_sky.iter().map(|s| s.to_string()).collect(),
        pinned_by_gameplay: weather.pinned_by_gameplay.iter().map(|s| s.to_string()).collect(),
        gameplay_preset: control.preset.as_ref().map(|(path, _)| path.clone()),
        preview: preview.0.clone(),
        season: weather.season.map(|s| s.label().to_string()),
        temperature: weather.temperature,
        time: weather.time,
        viewer: viewer.position.to_array(),
        here: WeatherHere { position: position.to_array(), values, surface, zoned },
        open_sky: cover.open,
        strikes: recent.0.iter().map(|s| [s.position.x, s.position.y, s.position.z, (weather.time - s.time) as f32]).collect(),
    };
    Ok(serde_json::to_value(state).unwrap_or_default())
}

/// Accepts `rain`, `Rain`, `engine://weather/rain` or a Content path.
pub(crate) fn preset_path(name: &str) -> String {
    let name = name.trim();
    match oxide_weather_core::engine_preset(name) {
        Some(preset) if !name.contains('/') || oxide_weather_core::is_engine_preset(name) => oxide_weather_core::engine_preset_path(preset.icon),
        _ => name.replace('\\', "/"),
    }
}

/// `oxide.weather.change`: gameplay's preset, not saved in the level.
fn change_method(In(params): In<Option<Value>>, mut control: ResMut<WeatherControl>, skies: Query<(Entity, &Sky)>) -> BrpResult {
    let params: ChangeParams = parse_params(params)?;
    let transition = params.transition.unwrap_or_else(|| first_sky(&skies).map_or(10.0, |(_, sky)| sky.weather_transition));
    control.preset = params.preset.map(|preset| (preset_path(&preset), transition.max(0.0)));
    Ok(Value::Null)
}

/// `oxide.weather.pin`: gameplay pins or releases a value.
fn pin_method(In(params): In<Option<Value>>, mut control: ResMut<WeatherControl>, weather: Res<LevelWeather>) -> BrpResult {
    let params: PinParams = parse_params(params)?;
    match params.value {
        Some(value) => {
            let direction = params.direction.unwrap_or_else(|| weather.values.wind_direction_degrees());
            control.pins.pin(params.field, value, direction);
        }
        None => control.pins.release(params.field),
    }
    Ok(Value::Null)
}

/// `oxide.weather.strike`.
fn strike_method(In(params): In<Option<Value>>, mut control: ResMut<WeatherControl>, viewer: Res<WeatherViewer>, weather: Res<LevelWeather>) -> BrpResult {
    let params: StrikeParams = parse_params(params.or(Some(Value::Object(Default::default()))))?;
    let position = match params.position {
        Some(p) => Vec3::from(p),
        None => {
            // A random place 0.6–3 km away, from the level's time.
            let r = oxide_weather_core::hash01(7, (weather.time * 1000.0) as u64);
            let angle = r * std::f32::consts::TAU;
            let distance = 600.0 + 2400.0 * oxide_weather_core::hash01(8, (weather.time * 1000.0) as u64);
            viewer.position.with_z(0.0) + Vec3::new(angle.cos(), angle.sin(), 0.0) * distance
        }
    };
    control.strikes.push(position);
    Ok(serde_json::json!({ "position": position.to_array() }))
}

/// `oxide.weather.forecast`: what the Sky's climate has in store.
fn forecast_method(
    In(params): In<Option<Value>>,
    skies: Query<(Entity, &Sky)>,
    climates: Res<Assets<oxide_render::weather::ClimateAsset>>,
    server: Res<AssetServer>,
) -> BrpResult {
    let params: ForecastParams = parse_params(params.or(Some(serde_json::json!({}))))?;
    let hours = params.hours.unwrap_or(24.0).clamp(0.0, 24.0 * 30.0) as f64;
    let Some((_, sky)) = first_sky(&skies) else { return Ok(serde_json::to_value(ForecastReply::default()).unwrap_or_default()) };
    let climate = if sky.forecast.is_empty() {
        None
    } else if sky.forecast.starts_with("engine://") {
        oxide_weather_core::engine_climate(&sky.forecast)
    } else {
        server.get_handle::<oxide_render::weather::ClimateAsset>(sky.forecast.clone()).and_then(|h| climates.get(&h)).map(|c| c.0.clone())
    };
    let Some(climate) = climate else {
        return Ok(serde_json::to_value(ForecastReply { climate: sky.forecast.clone(), stretches: Vec::new() }).unwrap_or_default());
    };
    let now = level_hours(sky);
    let stretches = oxide_weather_core::forecast(&climate, now, hours, sky.weather_seed as u64, sky.days_per_year, sky.latitude)
        .into_iter()
        .map(|s| ForecastStretch { preset: s.preset, from: (s.start - now).max(0.0) as f32, to: (s.end - now) as f32, season: s.season.label().into() })
        .collect();
    Ok(serde_json::to_value(ForecastReply { climate: sky.forecast.clone(), stretches }).unwrap_or_default())
}

/// `oxide.weather.preview`: the editor's Preview Weather.
fn preview_method(In(params): In<Option<Value>>, mut preview: ResMut<WeatherPreview>) -> BrpResult {
    let params: PreviewParams = parse_params(params.or(Some(serde_json::json!({}))))?;
    let wanted = params.preset.filter(|p| !p.trim().is_empty()).map(|p| preset_path(&p));
    if preview.0 != wanted {
        preview.0 = wanted;
    }
    Ok(Value::Null)
}

#[cfg(feature = "audio")]
mod sounds {
    use bevy::prelude::*;
    use oxide_audio::{AudioEmitter, AudioMixer, PlaySound, weather_clips};
    use oxide_remote::EditorOnly;
    use oxide_render::sky::Sky;
    use oxide_render::weather::{LevelWeather, LightningStrike, ViewWeather, WeatherCover};

    /// The bus of the weather, under Master.
    pub const WEATHER_BUS: &str = "Weather";
    /// Speed of sound, m/s.
    const SOUND_SPEED: f32 = 343.0;

    /// One loop of the weather.
    #[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
    pub enum WeatherLoop {
        LightRain,
        Rain,
        HeavyRain,
        /// The rain from inside, under a roof.
        UnderCover,
        Wind,
        StrongWind,
        Gusts,
        Blizzard,
        Dust,
    }

    impl WeatherLoop {
        const ALL: [WeatherLoop; 9] = [
            Self::LightRain,
            Self::Rain,
            Self::HeavyRain,
            Self::UnderCover,
            Self::Wind,
            Self::StrongWind,
            Self::Gusts,
            Self::Blizzard,
            Self::Dust,
        ];

        fn clip(self, sky: &Sky) -> &str {
            let s = &sky.sounds;
            let (own, engine) = match self {
                Self::LightRain => (&s.light_rain, weather_clips::RAIN_LIGHT),
                Self::Rain => (&s.rain, weather_clips::RAIN_MEDIUM),
                Self::HeavyRain => (&s.heavy_rain, weather_clips::RAIN_HEAVY),
                Self::UnderCover => (&s.rain_under_cover, weather_clips::RAIN_INTERIOR),
                Self::Wind => (&s.wind, weather_clips::WIND_LIGHT),
                Self::StrongWind => (&s.strong_wind, weather_clips::WIND_STRONG),
                Self::Gusts => (&s.gusts, weather_clips::WIND_GUSTS),
                Self::Blizzard => (&s.blizzard, weather_clips::BLIZZARD),
                Self::Dust => (&s.dust, weather_clips::WIND_DUST),
            };
            own_or(own, engine)
        }
    }

    /// The clip the Sky names, or the engine's.
    fn own_or<'a>(own: &'a str, engine: &'a str) -> &'a str {
        if own.trim().is_empty() { engine } else { own.trim() }
    }

    /// The gain (linear, 0–1) of each loop for the weather of this moment: the rain
    /// loops are crossfaded with equal power, the winds follow the speed with its gust.
    /// `open` is the sky above the listener: under a roof (0) the rain passes to the loop
    /// recorded inside, and the wind stays out.
    pub fn loop_gain(kind: WeatherLoop, weather: &LevelWeather, open: f32) -> f32 {
        let v = &weather.values;
        let rain = v.rain.clamp(0.0, 1.0);
        let wind = (weather.wind_now[0].hypot(weather.wind_now[1])).max(0.0);
        let smooth = |a: f32, b: f32, x: f32| {
            let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        // Triangles around 0.25, 0.6 and 1.0; their squares sum to one.
        let tri = |center: f32, width: f32| (1.0 - ((rain - center) / width).abs()).clamp(0.0, 1.0);
        let presence = smooth(0.0, 0.08, rain);
        let open = open.clamp(0.0, 1.0);
        let outside = presence * open.sqrt();
        let sheltered = 0.3 + 0.7 * open;
        match kind {
            WeatherLoop::LightRain => outside * (if rain <= 0.25 { 1.0 } else { tri(0.25, 0.35) }).sqrt(),
            WeatherLoop::Rain => outside * tri(0.6, if rain < 0.6 { 0.35 } else { 0.4 }).sqrt(),
            WeatherLoop::HeavyRain => outside * (if rain >= 1.0 { 1.0 } else { tri(1.0, 0.4) }).sqrt(),
            WeatherLoop::UnderCover => presence * (1.0 - open).sqrt() * (0.35 + 0.65 * rain),
            WeatherLoop::Wind => sheltered * smooth(1.0, 6.0, wind) * (1.0 - smooth(10.0, 18.0, wind) * 0.7),
            WeatherLoop::StrongWind => sheltered * smooth(8.0, 18.0, wind),
            WeatherLoop::Gusts => sheltered * smooth(5.0, 14.0, wind) * smooth(1.0, 1.5, weather.gust),
            WeatherLoop::Blizzard => sheltered * v.snow.clamp(0.0, 1.0) * smooth(6.0, 16.0, wind),
            WeatherLoop::Dust => sheltered * v.dust.clamp(0.0, 1.0),
        }
    }

    fn to_db(gain: f32) -> f32 {
        if gain <= 1e-3 { -60.0 } else { (20.0 * gain.log10()).max(-60.0) }
    }

    /// A thunder waiting for its sound to arrive.
    #[derive(Component)]
    struct PendingThunder {
        left: f32,
        distance: f32,
        seed: u64,
    }

    pub fn build(app: &mut App) {
        app.add_systems(Startup, ensure_bus).add_systems(PostUpdate, (drive_loops, schedule_thunder, play_thunder).after(oxide_render::weather::WeatherSystems::Resolve));
    }

    /// The Weather bus exists in every mixer (a project mixer without it gets it).
    fn ensure_bus(mut mixer: ResMut<AudioMixer>) {
        add_bus(&mut mixer);
    }

    fn add_bus(mixer: &mut AudioMixer) {
        if mixer.config.bus(WEATHER_BUS).is_none() {
            let dirty = mixer.dirty;
            mixer.edit(|config| config.buses.push(oxide_audio::BusConfig::new(WEATHER_BUS, Some("Master"))));
            mixer.dirty = dirty;
        }
    }

    fn drive_loops(
        mut commands: Commands,
        weather: Res<ViewWeather>,
        cover: Res<WeatherCover>,
        mut mixer: ResMut<AudioMixer>,
        skies: Query<(Entity, &Sky)>,
        mut loops: Query<(Entity, &WeatherLoop, &mut AudioEmitter)>,
    ) {
        if weather.active && mixer.config.bus(WEATHER_BUS).is_none() {
            add_bus(&mut mixer);
        }
        let sky = skies.iter().min_by_key(|(e, _)| *e).map(|(_, sky)| sky).filter(|_| weather.active);
        let mut present = [false; 9];
        for (entity, kind, mut emitter) in &mut loops {
            let index = WeatherLoop::ALL.iter().position(|k| k == kind).unwrap_or(0);
            let clip = sky.map(|sky| kind.clip(sky)).unwrap_or("");
            if present[index] || clip.is_empty() {
                commands.entity(entity).despawn();
                continue;
            }
            present[index] = true;
            let volume = to_db(loop_gain(*kind, &weather, cover.open));
            if emitter.clip != clip {
                emitter.clip = clip.to_string();
            }
            if (emitter.volume_db - volume).abs() > 0.05 {
                emitter.volume_db = volume;
            }
            // The wind whistles a little higher in a gust.
            if matches!(kind, WeatherLoop::Wind | WeatherLoop::StrongWind) {
                let pitch = 1.0 + (weather.gust - 1.0).clamp(-0.3, 0.6) * 0.08;
                if (emitter.pitch - pitch).abs() > 0.002 {
                    emitter.pitch = pitch;
                }
            }
        }
        let Some(sky) = sky else { return };
        for (index, kind) in WeatherLoop::ALL.into_iter().enumerate() {
            let clip = kind.clip(sky);
            if present[index] || clip.is_empty() {
                continue;
            }
            commands.spawn((
                Name::new(format!("Weather Sound {kind:?}")),
                kind,
                EditorOnly,
                AudioEmitter {
                    clip: clip.to_string(),
                    bus: WEATHER_BUS.into(),
                    volume_db: to_db(loop_gain(kind, &weather, cover.open)),
                    looping: true,
                    autoplay: true,
                    spatial: false,
                    ..default()
                },
            ));
        }
    }

    /// Each strike is heard after distance / 343 m/s.
    fn schedule_thunder(mut commands: Commands, mut strikes: MessageReader<LightningStrike>) {
        for strike in strikes.read() {
            commands.spawn((Name::new("Thunder"), EditorOnly, PendingThunder { left: strike.distance / SOUND_SPEED, distance: strike.distance, seed: strike.seed }));
        }
    }

    fn play_thunder(
        mut commands: Commands,
        time: Res<Time<Virtual>>,
        server: Res<AssetServer>,
        skies: Query<(Entity, &Sky)>,
        mut pending: Query<(Entity, &mut PendingThunder)>,
        mut sounds: MessageWriter<PlaySound>,
    ) {
        let sky = skies.iter().min_by_key(|(e, _)| *e).map(|(_, sky)| sky);
        for (entity, mut thunder) in &mut pending {
            thunder.left -= time.delta_secs();
            if thunder.left > 0.0 {
                continue;
            }
            commands.entity(entity).despawn();
            let Some(sky) = sky else { continue };
            // A crack under a kilometre, a rumble beyond, quieter with distance.
            let near = thunder.distance < 1000.0;
            let pick = |clips: &[&'static str]| clips[(thunder.seed % clips.len() as u64) as usize];
            let clip = if near {
                own_or(&sky.sounds.thunder_near, pick(&weather_clips::THUNDER_NEAR))
            } else {
                own_or(&sky.sounds.thunder_far, pick(&weather_clips::THUNDER_FAR))
            };
            let volume = -20.0 * (thunder.distance / 500.0).max(1.0).log10();
            sounds.write(PlaySound::new(server.load(clip.to_string()), WEATHER_BUS).volume_db(volume));
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn systems_have_compatible_access() {
            IntoSystem::into_system(ensure_bus).initialize(&mut World::new());
            IntoSystem::into_system(drive_loops).initialize(&mut World::new());
            IntoSystem::into_system(schedule_thunder).initialize(&mut World::new());
            IntoSystem::into_system(play_thunder).initialize(&mut World::new());
        }

        #[test]
        fn rain_loops_crossfade_with_equal_power() {
            let mut weather = LevelWeather { active: true, ..default() };
            for rain in [0.3, 0.45, 0.7, 0.85] {
                weather.values.rain = rain;
                let power: f32 = [WeatherLoop::LightRain, WeatherLoop::Rain, WeatherLoop::HeavyRain].iter().map(|k| loop_gain(*k, &weather, 1.0).powi(2)).sum();
                assert!((power - 1.0).abs() < 0.2, "rain {rain}: {power}");
            }
            weather.values.rain = 0.0;
            assert_eq!(loop_gain(WeatherLoop::Rain, &weather, 1.0), 0.0);
            weather.wind_now = [20.0, 0.0];
            assert!(loop_gain(WeatherLoop::StrongWind, &weather, 1.0) > 0.99);
            weather.wind_now = [0.0, 0.0];
            assert_eq!(loop_gain(WeatherLoop::Wind, &weather, 1.0), 0.0);
        }

        #[test]
        fn under_a_roof_the_rain_is_heard_from_inside() {
            let mut weather = LevelWeather { active: true, ..default() };
            weather.values.rain = 1.0;
            weather.wind_now = [20.0, 0.0];
            assert_eq!(loop_gain(WeatherLoop::UnderCover, &weather, 1.0), 0.0);
            assert_eq!(loop_gain(WeatherLoop::HeavyRain, &weather, 0.0), 0.0);
            assert_eq!(loop_gain(WeatherLoop::UnderCover, &weather, 0.0), 1.0);
            assert!(loop_gain(WeatherLoop::StrongWind, &weather, 0.0) < 0.5);
            // On the threshold of a door both are heard.
            assert!(loop_gain(WeatherLoop::UnderCover, &weather, 0.5) > 0.6 && loop_gain(WeatherLoop::HeavyRain, &weather, 0.5) > 0.6);
        }

        #[test]
        fn a_sky_without_clips_plays_the_engine_s() {
            let mut sky = Sky::default();
            assert_eq!(WeatherLoop::Rain.clip(&sky), weather_clips::RAIN_MEDIUM);
            sky.sounds.rain = "audio/my_rain.ogg".into();
            assert_eq!(WeatherLoop::Rain.clip(&sky), "audio/my_rain.ogg");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_have_compatible_access() {
        IntoSystem::into_system(state_method).initialize(&mut World::new());
        IntoSystem::into_system(change_method).initialize(&mut World::new());
        IntoSystem::into_system(pin_method).initialize(&mut World::new());
        IntoSystem::into_system(strike_method).initialize(&mut World::new());
        IntoSystem::into_system(forecast_method).initialize(&mut World::new());
        IntoSystem::into_system(preview_method).initialize(&mut World::new());
    }

    #[test]
    fn preset_names_become_paths() {
        assert_eq!(preset_path("Rain"), "engine://weather/rain");
        assert_eq!(preset_path("light rain"), "engine://weather/light_rain");
        assert_eq!(preset_path("weather\\monsoon.oxweather"), "weather/monsoon.oxweather");
    }
}
