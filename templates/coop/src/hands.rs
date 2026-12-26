//! What a player does with two keys: E uses what is near, Q plants a torch.

use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use oxide_runtime::actors::Actor;
use oxide_runtime::axes::{front, ground, over_ground};
use oxide_runtime::gameplay::prelude::*;

use crate::fire::Fire;
use crate::health::{Downed, HELP_SECS};
use crate::wood::Log;

pub const USE: &str = "use";
pub const PLANT: &str = "plant";

const TORCH: &str = "props/torch.oxactor";
/// How many logs fit on a back.
pub const MOST_LOGS: u32 = 3;
/// From the middle of a character to the ground (m).
const TO_THE_GROUND: f32 = 0.9;
/// Two torches are not nearer than this (m).
const BETWEEN_TORCHES: f32 = 3.0;

/// The logs on the back of a player.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Carrying {
    pub logs: u32,
}

/// What the key E does for a player where they stand now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Task {
    #[default]
    Nothing,
    /// Held: gets somebody back on their feet.
    Help(Entity),
    /// All the logs go on the fire.
    Feed(Entity),
    PickUp(Entity),
}

/// On every character, on every machine: each one finds it out by itself, so it is not shared.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct Hands(pub Task);

pub fn plugin(app: &mut App) {
    app.share::<Carrying>()
        .register_required_components::<Carrying, Hands>()
        .add_input_context("camp", 0, true)
        .add_input_action(ActionDef::new(USE, ActionKind::Button, "camp").bind(KeyCode::KeyE).bind(GamepadButton::West))
        .add_input_action(ActionDef::new(PLANT, ActionKind::Button, "camp").bind(KeyCode::KeyQ).bind(GamepadButton::North))
        .add_systems(FixedUpdate, look_around.before(GameplaySystems))
        .add_systems(FixedUpdate, (use_hands, plant_a_torch).chain().in_set(GameplaySystems));
}

/// What is within reach. A friend comes before the fire, the fire before a log.
fn look_around(
    mut characters: Query<(Entity, &Transform, &Carrying, &mut Hands, Has<Downed>)>,
    downed: Query<(Entity, &GlobalTransform), With<Downed>>,
    fires: Query<(Entity, &Fire, &GlobalTransform)>,
    logs: Query<(Entity, &GlobalTransform), With<Log>>,
) {
    for (character, place, carrying, mut hands, down) in &mut characters {
        let feet = place.translation - Vec3::Z * TO_THE_GROUND;
        let near = |at: &GlobalTransform| ground(at.translation() - feet).length();
        let task = if down {
            Task::Nothing
        } else if let Some((friend, _)) = nearest(downed.iter().filter(|(friend, _)| *friend != character).map(|(friend, at)| (friend, near(at))), 1.8) {
            Task::Help(friend)
        } else if let Some((fire, _)) = nearest(
            fires.iter().filter(|(_, fire, _)| carrying.logs > 0 && fire.wood < fire.most - 5.0).map(|(entity, fire, at)| (entity, near(at) - if fire.campfire { 0.8 } else { 0.0 })),
            1.6,
        ) {
            Task::Feed(fire)
        } else if let Some((log, _)) = nearest(logs.iter().filter(|_| carrying.logs < MOST_LOGS).map(|(log, at)| (log, near(at))), 1.7) {
            Task::PickUp(log)
        } else {
            Task::Nothing
        };
        hands.set_if_neq(Hands(task));
    }
}

fn nearest(all: impl Iterator<Item = (Entity, f32)>, within: f32) -> Option<(Entity, f32)> {
    all.filter(|(_, distance)| *distance < within).min_by(|a, b| a.1.total_cmp(&b.1))
}

/// On the machine that decides. `PlayerInput` is what the player of this character did in this
/// step, whether they sit here or on the other side of the world.
fn use_hands(
    time: Res<Time>,
    players: Query<&PlayerInput>,
    mut characters: Query<(Entity, &Hands, &ControlledBy, &mut Carrying)>,
    mut fires: Query<&mut Fire>,
    mut downed: Query<&mut Downed>,
    mut flow: MessageWriter<GameFlow>,
    mut commands: Commands,
) {
    // Two players who reach for the same log in the same step: one of them has it.
    let mut taken = HashSet::new();
    for (character, hands, controlled, mut carrying) in &mut characters {
        let Ok(input) = players.get(controlled.0) else { continue };
        match hands.0 {
            Task::Help(friend) if input.pressed(USE) => {
                if let Ok(mut downed) = downed.get_mut(friend) {
                    downed.help = (downed.help + time.delta_secs() / HELP_SECS).min(1.0);
                    if downed.help >= 1.0 {
                        flow.write(GameFlow::AddScore { points: 3, player: Some(character) });
                    }
                }
            }
            Task::Feed(fire) if input.just_pressed(USE) => {
                if let Ok(mut fire) = fires.get_mut(fire) {
                    fire.feed(carrying.logs);
                    flow.write(GameFlow::AddScore { points: carrying.logs as i64, player: Some(character) });
                    carrying.logs = 0;
                }
            }
            Task::PickUp(log) if input.just_pressed(USE) && taken.insert(log) => {
                commands.entity(log).despawn();
                carrying.logs += 1;
            }
            _ => {}
        }
    }
}

/// A log becomes a torch. An Actor that the server spawns appears on every machine, and a saved
/// world remembers it: the torches of last night are still there.
fn plant_a_torch(
    players: Query<&PlayerInput>,
    mut characters: Query<(&Transform, &ControlledBy, &mut Carrying), Without<Downed>>,
    fires: Query<&GlobalTransform, With<Fire>>,
    mut commands: Commands,
) {
    for (place, controlled, mut carrying) in &mut characters {
        if carrying.logs == 0 || !players.get(controlled.0).is_ok_and(|input| input.just_pressed(PLANT)) {
            continue;
        }
        let feet = place.translation.z - TO_THE_GROUND;
        let at = over_ground(ground(place.translation + front(place.rotation) * 0.9), feet);
        if fires.iter().all(|fire| fire.translation().distance(at) > BETWEEN_TORCHES) {
            carrying.logs -= 1;
            commands.spawn((Actor::new(TORCH), Transform::from_translation(at)));
        }
    }
}
