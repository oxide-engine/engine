//! The night: how long it lasts, the sky that turns, how many of them the camp has seen.

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::renderer::sky::Sky;

/// From dusk to dawn (s).
pub const NIGHT_SECS: f32 = 240.0;

/// The hours at which the night begins and ends; the second one is of the next day.
const DUSK: f32 = 20.0;
const DAWN: f32 = 24.0 + 6.4;

/// The camp goes on from one night to the next, and is saved with the world.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct Camp {
    /// The first is 1. Each one brings more shades.
    pub night: u32,
}

impl Default for Camp {
    fn default() -> Self {
        Self { night: 1 }
    }
}

pub fn plugin(app: &mut App) {
    app.insert_resource(GameMode {
        name: "Campfire".into(),
        // Whoever sees the dawn has won.
        time_limit_secs: NIGHT_SECS,
        on_time_up: MatchResult::Won,
        lives: 3,
        respawn_delay_secs: 4.0,
        ..default()
    })
    .init_resource::<Camp>()
    .share_resource::<Camp>()
    .add_observer(after_the_night)
    .add_systems(Update, turn_the_sky.run_if(game_running));
}

/// It is triggered where the match is decided; the others see the new number, which is shared.
fn after_the_night(night: On<MatchEnded>, mut camp: ResMut<Camp>) {
    if night.result == MatchResult::Won {
        camp.night += 1;
    }
}

/// The hour comes from the time of the match, which everybody has: every machine turns its own
/// sky, and nothing travels for it.
fn turn_the_sky(state: Res<State<GameState>>, night: Res<MatchState>, mut skies: Query<&mut Sky>) {
    let passed = if *state.get() == GameState::MainMenu { 0.0 } else { (night.elapsed_secs / NIGHT_SECS).clamp(0.0, 1.0) };
    // Quickly into the dark, slowly out of it.
    let hour = (DUSK + (DAWN - DUSK) * passed.powf(0.8)) % 24.0;
    for mut sky in &mut skies {
        if (sky.time_of_day - hour).abs() > 1e-4 {
            sky.time_of_day = hour;
        }
    }
}
