//! The logs that lie in the wood.

use bevy::prelude::*;
use bevy::time::common_conditions::on_timer;
use oxide_runtime::actors::Actor;
use oxide_runtime::gameplay::prelude::*;
use std::time::Duration;

use crate::dice;

const LOG: &str = "props/log.oxactor";

/// A log on the ground.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Log;

/// Where a log can be found: the level has many of these, more than there are logs.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct LogSpot;

pub fn plugin(app: &mut App) {
    // Logs are made and taken away during play: the server does it, and they appear and
    // disappear for everybody.
    app.share::<Log>()
        .register_type::<LogSpot>()
        .add_observer(|_: On<MatchStarted>, mut commands: Commands| commands.run_system_cached(fill))
        .add_systems(FixedUpdate, fall.in_set(GameplaySystems).run_if(on_timer(Duration::from_secs(2))));
}

/// More players find more wood.
fn wanted(players: usize) -> usize {
    7 + 3 * players
}

/// All the logs of a new night.
fn fill(spots: Query<&GlobalTransform, With<LogSpot>>, players: Query<(), With<PlayerState>>, step: Res<Step>, mut commands: Commands) {
    let mut free: Vec<Vec3> = spots.iter().map(GlobalTransform::translation).collect();
    for index in 0..wanted(players.iter().count()).min(free.len()) {
        let chosen = dice(step.0.wrapping_add(index as u32)) as usize % free.len();
        drop_log(&mut commands, free.swap_remove(chosen), index as u32);
    }
}

/// Another one falls where there is none.
fn fall(
    spots: Query<&GlobalTransform, With<LogSpot>>,
    logs: Query<&GlobalTransform, With<Log>>,
    players: Query<(), With<PlayerState>>,
    step: Res<Step>,
    mut commands: Commands,
) {
    if logs.iter().count() >= wanted(players.iter().count()) {
        return;
    }
    let free: Vec<Vec3> = spots.iter().map(GlobalTransform::translation).filter(|spot| logs.iter().all(|log| log.translation().distance(*spot) > 1.0)).collect();
    if !free.is_empty() {
        drop_log(&mut commands, free[dice(step.0) as usize % free.len()], step.0);
    }
}

fn drop_log(commands: &mut Commands, at: Vec3, turn: u32) {
    let turned = Quat::from_rotation_z(dice(turn) as f32 % std::f32::consts::TAU);
    // `MatchScoped`: it goes away with the match.
    commands.spawn((Actor::new(LOG), Log, Transform::from_translation(at).with_rotation(turned), MatchScoped));
}
