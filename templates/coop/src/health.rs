//! Getting hurt, falling, and being helped up by a friend.

use bevy::prelude::*;
use bevy::time::common_conditions::on_timer;
use oxide_runtime::gameplay::prelude::*;
use std::time::Duration;

use crate::fire::{Fire, in_the_light};
use crate::hands::Carrying;

pub const FULL: f32 = 100.0;
/// How long a friend holds E to get somebody up (s).
pub const HELP_SECS: f32 = 2.5;
/// How long who fell waits for a friend (s).
const PATIENCE: f32 = 25.0;

#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct Health {
    pub left: f32,
}

impl Default for Health {
    fn default() -> Self {
        Self { left: FULL }
    }
}

/// On a player who fell. Without friends on their feet it is over at once.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Downed {
    /// How long they still wait (s).
    pub seconds: f32,
    /// How much they were helped: 1, and they are up.
    pub help: f32,
}

pub fn plugin(app: &mut App) {
    app.share::<Health>()
        .share::<Downed>()
        .add_systems(FixedUpdate, (fall, get_up).chain().in_set(GameplaySystems))
        .add_systems(FixedUpdate, (warm_up, wait_for_help).in_set(GameplaySystems).run_if(on_timer(Duration::from_secs(1))));
}

/// The legs of a character: the controller is shared, so the player's own machine knows at once
/// that they cannot walk.
fn legs(walk: bool) -> ThirdPersonController {
    if walk {
        ThirdPersonController { walk_speed: 3.4, run_speed: 5.8, jump_speed: 5.0, ..default() }
    } else {
        ThirdPersonController { walk_speed: 0.0, run_speed: 0.0, jump_speed: 0.0, turn_rate: 0.0 }
    }
}

fn fall(mut hurt: Query<(Entity, &Health, &mut Carrying), (Changed<Health>, Without<Downed>)>, mut commands: Commands) {
    for (character, health, mut carrying) in &mut hurt {
        if health.left <= 0.0 {
            carrying.logs = 0;
            commands.entity(character).insert((Downed { seconds: PATIENCE, help: 0.0 }, legs(false)));
        }
    }
}

fn get_up(mut downed: Query<(Entity, &Downed, &mut Health)>, mut commands: Commands) {
    for (character, downed, mut health) in &mut downed {
        if downed.help >= 1.0 {
            health.left = FULL * 0.5;
            commands.entity(character).remove::<Downed>().insert(legs(true));
        }
    }
}

/// Beside a fire one feels better.
fn warm_up(mut characters: Query<(&mut Health, &GlobalTransform), Without<Downed>>, fires: Query<(&Fire, &GlobalTransform)>) {
    for (mut health, place) in &mut characters {
        if health.left < FULL && in_the_light(place.translation(), &fires) {
            health.left = (health.left + 5.0).min(FULL);
        }
    }
}

/// Who fell loses a life if nobody comes, or if there is nobody left to come. The framework
/// does the rest: it takes the character away, and gives them another one by the fire.
fn wait_for_help(
    mut downed: Query<(Entity, &mut Downed)>,
    standing: Query<(), (With<Health>, Without<Downed>)>,
    mut helped: Local<bevy::ecs::entity::EntityHashMap<f32>>,
    mut flow: MessageWriter<GameFlow>,
) {
    for (character, mut downed) in &mut downed {
        downed.seconds -= 1.0;
        // The friend let go: from the beginning.
        if helped.insert(character, downed.help) == Some(downed.help) && downed.help > 0.0 {
            downed.help = 0.0;
        }
        if downed.seconds <= 0.0 || standing.is_empty() {
            flow.write(GameFlow::PlayerDied(Some(character)));
        }
    }
    helped.retain(|character, _| downed.contains(*character));
}
