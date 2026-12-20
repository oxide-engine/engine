//! Rain, splashes, snow and dust: particle effects of the VFX system around the camera.
//!
//! The engine's effects are built here in code; a project can replace each one on the
//! Sky (`effects.rain_effect`, …) with a `.oxfx` of its Content. The weather drives
//! them as the Live binds do, through [`ParticleOverrides`]: the spawn rate follows
//! `rain`, `snow` or `dust` (times `r.weather.precipitation_density`), without
//! rewriting files or compiling shaders.

use bevy::prelude::*;

use super::{LevelWeather, ViewWeather, WeatherSystems};
use crate::effect_model::*;
use crate::effect_model::Sprite;
use crate::scalability::RenderScalability;
use crate::settings::RenderInternal;
use crate::sky::Sky;
use crate::vfx::{ParticleEffect, ParticleOverrides};

/// One of the weather's effects.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub enum WeatherEffect {
    Rain,
    Splash,
    Snow,
    Dust,
}

impl WeatherEffect {
    pub const ALL: [WeatherEffect; 4] = [Self::Rain, Self::Splash, Self::Snow, Self::Dust];

    fn name(self) -> &'static str {
        match self {
            Self::Rain => "Weather Rain",
            Self::Splash => "Weather Splashes",
            Self::Snow => "Weather Snow",
            Self::Dust => "Weather Dust",
        }
    }

    /// The project's replacement on the Sky, if any.
    fn file(self, sky: &Sky) -> &str {
        let e = &sky.effects;
        match self {
            Self::Rain => &e.rain_effect,
            Self::Splash => &e.splash_effect,
            Self::Snow => &e.snow_effect,
            Self::Dust => &e.dust_effect,
        }
        .trim()
    }

    /// How much of the effect, 0–1, from the weather.
    pub fn amount(self, weather: &LevelWeather) -> f32 {
        let v = &weather.values;
        match self {
            Self::Rain | Self::Splash => v.rain,
            Self::Snow => v.snow,
            Self::Dust => v.dust,
        }
        .clamp(0.0, 1.0)
    }

    /// How the particle count grows with the amount: 10 000 drops for a drizzle,
    /// 150 000 for a downpour.
    pub fn density(self, amount: f32) -> f32 {
        match self {
            Self::Rain => amount.powf(1.95),
            Self::Splash | Self::Snow => amount.powf(1.5),
            Self::Dust => amount,
        }
    }

    /// The engine's effect.
    pub fn definition(self) -> EffectDef {
        match self {
            Self::Rain => rain(),
            Self::Splash => splash(),
            Self::Snow => snow(),
            Self::Dust => dust(),
        }
    }
}

fn color(start: [f32; 4], middle: [f32; 4], end: [f32; 4], middle_time: f32) -> Module {
    Module::ColorOverLife(ColorOverLife {
        start: LinearColor(start),
        middle: LinearColor(middle),
        end: LinearColor(end),
        middle_time,
        ..default()
    })
}

/// Stretched drops falling at 7–9 m/s plus the wind; they die where they land.
pub fn rain() -> EffectDef {
    const COUNT: u32 = 150_000;
    let lifetime = [3.0, 3.4];
    EffectDef {
        capacity: COUNT,
        modules: vec![
            Module::SpawnRate(SpawnRate { rate: COUNT as f32 / 3.2, ..default() }),
            Module::Lifetime(Lifetime { seconds: lifetime, ..default() }),
            Module::CameraBox(CameraBox { size: [40.0, 40.0, 25.0], offset: [0.0, 0.0, 8.0], ..default() }),
            Module::Velocity(Velocity { speed: [7.0, 9.0], direction: [0.0, 0.0, -1.0], spread: 0.0, ..default() }),
            Module::Wind(Wind { strength: 1.0, response: 3.0, ..default() }),
            Module::Collision(Collision { source: CollisionSource::Above, kill: true, radius: 0.0, ..default() }),
            color([0.55, 0.6, 0.66, 0.0], [0.55, 0.6, 0.66, 0.22], [0.55, 0.6, 0.66, 0.22], 0.06),
            Module::SizeOverLife(SizeOverLife { start: 0.012, end: 0.012, random: 0.3, ..default() }),
            Module::Sprite(Sprite {
                stretch: 4.5,
                blend: ParticleBlend::Additive,
                soft_distance: 0.0,
                lighting: ParticleLighting::Lit,
                wrap: 1.0,
                ..default()
            }),
        ],
    }
}

/// Small crowns where drops land, on the ground and on the roofs.
pub fn splash() -> EffectDef {
    const COUNT: u32 = 2_000;
    EffectDef {
        capacity: COUNT,
        modules: vec![
            Module::SpawnRate(SpawnRate { rate: COUNT as f32 / 0.35, ..default() }),
            Module::Lifetime(Lifetime { seconds: [0.18, 0.35], ..default() }),
            Module::GroundSurface(GroundSurface { radius: 14.0, offset: 0.01, ..default() }),
            Module::Velocity(Velocity { speed: [0.8, 1.6], direction: [0.0, 0.0, 1.0], spread: 35.0, ..default() }),
            Module::Gravity(Gravity { acceleration: [0.0, 0.0, -9.81], ..default() }),
            color([0.6, 0.65, 0.7, 0.35], [0.6, 0.65, 0.7, 0.25], [0.6, 0.65, 0.7, 0.0], 0.4),
            Module::SizeOverLife(SizeOverLife { start: 0.015, end: 0.05, random: 0.3, ..default() }),
            Module::Sprite(Sprite { blend: ParticleBlend::Additive, soft_distance: 0.0, lighting: ParticleLighting::Lit, wrap: 1.0, ..default() }),
        ],
    }
}

/// Lit flakes drifting at 1–2 m/s with a little turbulence.
pub fn snow() -> EffectDef {
    const COUNT: u32 = 40_000;
    EffectDef {
        capacity: COUNT,
        modules: vec![
            Module::SpawnRate(SpawnRate { rate: COUNT as f32 / 12.0, ..default() }),
            Module::Lifetime(Lifetime { seconds: [11.0, 13.0], ..default() }),
            Module::CameraBox(CameraBox { size: [30.0, 30.0, 18.0], offset: [0.0, 0.0, 5.0], ..default() }),
            Module::Velocity(Velocity { speed: [1.0, 1.8], direction: [0.0, 0.0, -1.0], spread: 10.0, ..default() }),
            Module::Turbulence(Turbulence { strength: 0.8, frequency: 0.5, speed: 0.6, ..default() }),
            Module::Gravity(Gravity { acceleration: [0.0, 0.0, -0.4], ..default() }),
            Module::Drag(Drag { amount: 0.25, ..default() }),
            Module::Wind(Wind { strength: 1.0, response: 1.0, ..default() }),
            Module::Collision(Collision { source: CollisionSource::Above, kill: true, radius: 0.0, ..default() }),
            color([0.95, 0.97, 1.0, 0.0], [0.95, 0.97, 1.0, 0.9], [0.95, 0.97, 1.0, 0.9], 0.05),
            Module::SizeOverLife(SizeOverLife { start: 0.025, end: 0.025, random: 0.4, ..default() }),
            Module::Rotation(Rotation { spin: [-90.0, 90.0], random_start: true, ..default() }),
            Module::Sprite(Sprite { blend: ParticleBlend::Alpha, soft_distance: 0.0, lighting: ParticleLighting::Lit, wrap: 0.8, ..default() }),
        ],
    }
}

/// Few, large, soft grains of sand and dust carried by the wind.
pub fn dust() -> EffectDef {
    const COUNT: u32 = 2_500;
    EffectDef {
        capacity: COUNT,
        modules: vec![
            Module::SpawnRate(SpawnRate { rate: COUNT as f32 / 9.0, ..default() }),
            Module::Lifetime(Lifetime { seconds: [7.0, 9.0], ..default() }),
            Module::CameraBox(CameraBox { size: [60.0, 60.0, 14.0], offset: [0.0, 0.0, 3.0], ..default() }),
            Module::Velocity(Velocity { speed: [0.2, 0.6], direction: [0.0, 0.0, 1.0], spread: 90.0, ..default() }),
            Module::Turbulence(Turbulence { strength: 1.2, frequency: 0.15, speed: 0.4, ..default() }),
            Module::Wind(Wind { strength: 1.0, response: 0.6, ..default() }),
            color([0.78, 0.63, 0.45, 0.0], [0.78, 0.63, 0.45, 0.07], [0.78, 0.63, 0.45, 0.0], 0.5),
            Module::SizeOverLife(SizeOverLife { start: 1.5, end: 3.0, random: 0.4, ..default() }),
            Module::Rotation(Rotation { spin: [-10.0, 10.0], random_start: true, ..default() }),
            Module::Sprite(Sprite { blend: ParticleBlend::Alpha, soft_distance: 1.0, lighting: ParticleLighting::Lit, wrap: 1.0, ..default() }),
        ],
    }
}

pub(crate) fn build(app: &mut App) {
    app.add_systems(PostUpdate, drive_effects.after(WeatherSystems::Resolve));
}

/// Spawns, feeds and stops the weather's effects.
fn drive_effects(
    mut commands: Commands,
    weather: Res<ViewWeather>,
    skies: Query<(Entity, &Sky)>,
    scalability: Option<Res<RenderScalability>>,
    mut effects: Query<(Entity, &WeatherEffect, &mut ParticleEffect, Option<&mut ParticleOverrides>)>,
) {
    let sky = skies.iter().min_by_key(|(entity, _)| *entity).map(|(_, sky)| sky);
    let density = scalability.as_ref().map_or(1.0, |s| s.weather.precipitation_density.clamp(0.0, 1.0));
    let mut present = [false; 4];
    for (entity, kind, mut effect, overrides) in &mut effects {
        let index = WeatherEffect::ALL.iter().position(|k| k == kind).unwrap_or(0);
        if present[index] {
            commands.entity(entity).despawn();
            continue;
        }
        present[index] = true;
        let Some(sky) = sky.filter(|_| weather.active) else {
            commands.entity(entity).despawn();
            continue;
        };
        // The project's file, or the engine's effect.
        let file = kind.file(sky);
        if effect.effect != file {
            effect.effect = file.to_string();
            if file.is_empty() {
                effect.definition = kind.definition();
            }
        }
        let amount = kind.amount(&weather);
        let base = effect.definition.spawn_rate();
        let rate = base * kind.density(amount) * density;
        let playing = rate > 0.01;
        if effect.playing != playing {
            effect.playing = playing;
        }
        let path = effect.definition.active().find_map(|m| matches!(m, Module::SpawnRate(_)).then_some(()));
        if path.is_some() {
            let key = "spawn_rate.rate".to_string();
            let wanted = ([rate, 0.0, 0.0, 0.0], 1usize);
            match overrides {
                Some(mut o) => {
                    if o.values.get(&key) != Some(&wanted) {
                        o.values.insert(key, wanted);
                    }
                }
                None => {
                    let mut o = ParticleOverrides::default();
                    o.values.insert(key, wanted);
                    commands.entity(entity).insert(o);
                }
            }
        }
    }
    // Spawn what is missing, only once it is needed (no entity for a clear sky).
    let Some(sky) = sky.filter(|_| weather.active) else { return };
    for (index, kind) in WeatherEffect::ALL.into_iter().enumerate() {
        if present[index] || kind.amount(&weather) <= 0.001 {
            continue;
        }
        let file = kind.file(sky).to_string();
        let definition = kind.definition();
        let mut overrides = ParticleOverrides::default();
        overrides.values.insert("spawn_rate.rate".into(), ([0.0; 4], 1));
        commands.spawn((
            Name::new(kind.name()),
            kind,
            RenderInternal,
            ParticleEffect { effect: file, playing: false, definition },
            overrides,
            Transform::IDENTITY,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_effects_has_compatible_access() {
        IntoSystem::into_system(drive_effects).initialize(&mut World::new());
    }

    #[test]
    fn the_engine_effects_are_valid_and_scale_with_the_weather() {
        for kind in WeatherEffect::ALL {
            let def = kind.definition();
            assert!(def.capacity > 0 && def.spawn_rate() > 0.0);
            let back = EffectDef::from_ron(&def.to_ron()).unwrap();
            assert_eq!(back, def);
            // The steady count stays inside the capacity.
            assert!(def.spawn_rate() * def.lifetime()[1] <= def.capacity as f32 * 1.1, "{kind:?}");
        }
        let drizzle = WeatherEffect::Rain.density(0.25) * 150_000.0;
        assert!((8_000.0..12_000.0).contains(&drizzle), "{drizzle}");
        assert_eq!(WeatherEffect::Rain.density(1.0), 1.0);
        assert_eq!(WeatherEffect::Rain.density(0.0), 0.0);
    }
}
