//! The times that the look of the world is made of: waves, wind, clouds, the hour of the
//! day. Each machine moves them by itself; what is needed is that they start from the same
//! moment, and that who is a little off comes back without anybody seeing it.

use bevy::prelude::*;
use oxide_net::{Role, ShareAppExt, Step, has_authority};
use oxide_net::online::NetClock;
use oxide_render::material_graph::clock::MaterialClock;
use oxide_render::sky::Sky;
use oxide_render::weather::WeatherControl;
use std::time::Duration;

/// The times of the server at a step.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct WorldTimes {
    step: u32,
    /// Seconds of the materials, of the wind and of the weather.
    materials: f64,
    /// Seconds of the waves.
    water: f64,
    /// Of the sky, if the level has one.
    day: Option<[f32; 2]>,
    weather: String,
    /// The weather that the game chose instead of the sky's, and how long it takes to come (s).
    chosen: Option<(String, f32)>,
}

/// Steps between two times that are told: with nothing to correct they are never needed.
const EVERY: u32 = 64;

/// Farther than this (s) from the server's time it jumps; nearer it glides there.
const TOO_FAR: f64 = 1.0;

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<WorldTimes>()
        .share_resource::<WorldTimes>()
        .add_systems(FixedPostUpdate, tell.run_if(has_authority))
        .add_systems(PreUpdate, follow.after(oxide_net::online::ClockSystems::Listen).run_if(|role: Res<Role>| *role == Role::Client));
}

fn sky_of<'a>(skies: impl Iterator<Item = (Entity, &'a Sky)>) -> Option<&'a Sky> {
    skies.min_by_key(|(entity, _)| *entity).map(|(_, sky)| sky)
}

fn tell(
    step: Res<Step>,
    role: Res<Role>,
    materials: Option<Res<MaterialClock>>,
    #[cfg(feature = "water")] water: Option<Res<oxide_water::WaterClock>>,
    skies: Query<(Entity, &Sky)>,
    control: Option<Res<WeatherControl>>,
    mut times: ResMut<WorldTimes>,
) {
    if !role.is_serving() {
        return;
    }
    let sky = sky_of(skies.iter());
    let weather = sky.map_or("", |sky| sky.weather.as_str());
    let chosen = control.and_then(|control| control.preset.clone());
    if step.since(times.step).unsigned_abs() < EVERY && times.weather == weather && times.chosen == chosen {
        return;
    }
    #[cfg(feature = "water")]
    let water = water.map_or(0.0, |water| water.0);
    #[cfg(not(feature = "water"))]
    let water = 0.0;
    *times = WorldTimes {
        step: step.0,
        materials: materials.map_or(0.0, |clock| clock.elapsed.as_secs_f64()),
        water,
        day: sky.map(|sky| [sky.time_of_day, sky.day_of_year]),
        weather: weather.to_owned(),
        chosen,
    };
}

/// Where a time goes in this frame, to be where the server's is.
fn towards(here: f64, there: f64) -> f64 {
    let off = there - here;
    if off.abs() > TOO_FAR { there } else { here + off * 0.02 }
}

#[allow(clippy::too_many_arguments)]
fn follow(
    clock: Res<NetClock>,
    fixed: Res<Time<Fixed>>,
    times: Res<WorldTimes>,
    materials: Option<ResMut<MaterialClock>>,
    #[cfg(feature = "water")] water: Option<ResMut<oxide_water::WaterClock>>,
    mut skies: Query<(Entity, &mut Sky)>,
    control: Option<ResMut<WeatherControl>>,
) {
    if !clock.is_synced() || times.step == 0 {
        return;
    }
    let since = (clock.shown - times.step as f64) * fixed.timestep().as_secs_f64();
    // Long without news (the server stands still): there is nothing to follow.
    if since.abs() > 5.0 {
        return;
    }
    if let Some(mut materials) = materials {
        materials.elapsed = Duration::from_secs_f64(towards(materials.elapsed.as_secs_f64(), times.materials + since).max(0.0));
    }
    #[cfg(feature = "water")]
    if let Some(mut water) = water {
        water.0 = towards(water.0, times.water + since);
    }
    if !times.is_changed() {
        return;
    }
    if let Some(mut control) = control
        && control.preset != times.chosen
    {
        control.preset = times.chosen.clone();
    }
    let Some(first) = skies.iter().map(|(entity, _)| entity).min() else { return };
    let Ok((_, mut sky)) = skies.get_mut(first) else { return };
    if let Some([hour, day]) = times.day
        && ((sky.time_of_day - hour).abs() > 0.02 || sky.day_of_year != day)
    {
        (sky.time_of_day, sky.day_of_year) = (hour, day);
    }
    if sky.weather != times.weather {
        sky.weather = times.weather.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(tell).initialize(&mut World::new());
        IntoSystem::into_system(follow).initialize(&mut World::new());
    }

    #[test]
    fn a_time_glides_or_jumps() {
        assert_eq!(towards(10.0, 100.0), 100.0);
        let mut here = 10.0;
        for _ in 0..300 {
            let next = towards(here, 10.5);
            assert!(next >= here && next - here < 0.02);
            here = next;
        }
        assert!((here - 10.5).abs() < 0.01);
    }
}
