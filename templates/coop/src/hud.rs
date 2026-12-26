//! What the HUD shows. The document is `Content/ui/screens/hud.oxui`: open it in the UI Editor.
//!
//! With two players on one screen the engine makes one HUD for each, in their half. What starts
//! with `player:` in the document is of the player whose half it is.

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;

use crate::fire::Fire;
use crate::hands::{Carrying, Hands, MOST_LOGS, Task};
use crate::health::{Downed, FULL, Health};
use crate::night::{Camp, NIGHT_SECS};
use crate::players::written_color_of;

/// The HUD of a player at this machine, beside their `PlayerState`.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct Status {
    /// 0..1.
    pub health: f32,
    pub logs: u32,
    /// The words of what the key does now, as a key of `Content/ui/locale`; empty: nothing.
    pub prompt: String,
    /// The key: `E`, or a button when they have a gamepad.
    pub key: String,
    /// 0..1, while they hold it.
    pub progress: f32,
    pub can_plant: bool,
    pub plant_key: String,
    pub down: bool,
    /// Seconds before nobody can help any more.
    pub waiting: f32,
    /// A second player without a gamepad.
    pub no_gamepad: bool,
}

/// What everybody's HUD shows.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct CampView {
    pub night: u32,
    /// How much wood the campfire has, 0..1, and how long it lasts (s).
    pub fire: f32,
    pub fire_secs: u32,
    pub low: bool,
    /// How much of the night has passed, 0..1.
    pub passed: f32,
    pub team: Vec<Mate>,
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default)]
pub struct Mate {
    pub name: String,
    pub color: String,
    pub score: i64,
    pub lives: u32,
    pub down: bool,
    /// There and back to the server (ms); 0 for who sits at it.
    pub ping: u32,
}

pub fn plugin(app: &mut App) {
    app.register_type::<Status>()
        .register_type::<CampView>()
        .init_resource::<CampView>()
        .add_systems(Update, (look_at_the_camp, look_at_the_players).run_if(game_running));
}

fn look_at_the_camp(
    camp: Res<Camp>,
    night: Res<MatchState>,
    fires: Query<&Fire>,
    players: Query<(&PlayerState, Option<&Controls>)>,
    downed: Query<(), With<Downed>>,
    mut view: ResMut<CampView>,
) {
    let fire = fires.iter().find(|fire| fire.campfire).cloned().unwrap_or_default();
    let mut team: Vec<(u32, Mate)> = players
        .iter()
        .map(|(player, controls)| {
            let mate = Mate {
                name: player.name.clone(),
                color: written_color_of(player.number),
                score: player.score,
                lives: player.lives_left,
                down: controls.is_some_and(|controls| controls.iter().any(|character| downed.contains(character))),
                ping: player.ping_ms.round() as u32,
            };
            (player.number, mate)
        })
        .collect();
    team.sort_by_key(|(number, _)| *number);
    view.set_if_neq(CampView {
        night: camp.night,
        fire: fire.strength(),
        fire_secs: fire.wood.ceil() as u32,
        low: fire.wood < 20.0,
        passed: (night.elapsed_secs / NIGHT_SECS).clamp(0.0, 1.0),
        team: team.into_iter().map(|(_, mate)| mate).collect(),
    });
}

fn look_at_the_players(
    mut players: Query<(Entity, &PlayerState, &LocalPlayer, Option<&Controls>, Option<&mut Status>)>,
    characters: Query<(&Health, &Carrying, &Hands, Option<&Downed>)>,
    helped: Query<&Downed>,
    mut commands: Commands,
) {
    for (player, _, local, controls, status) in &mut players {
        let Some(mut status) = status else {
            commands.entity(player).insert(Status::default());
            continue;
        };
        let gamepad = matches!(local.devices, Devices::Gamepad(_));
        let mut now = Status {
            key: if gamepad { "X" } else { "E" }.into(),
            plant_key: if gamepad { "Y" } else { "Q" }.into(),
            no_gamepad: local.devices == Devices::Nothing,
            ..default()
        };
        if let Some((health, carrying, hands, downed)) = controls.and_then(Controls::pawn).and_then(|character| characters.get(character).ok()) {
            now.health = health.left / FULL;
            now.logs = carrying.logs;
            now.can_plant = carrying.logs > 0 && downed.is_none();
            now.down = downed.is_some();
            now.waiting = downed.map_or(0.0, |downed| downed.seconds);
            now.prompt = match hands.0 {
                Task::Help(friend) => {
                    now.progress = helped.get(friend).map_or(0.0, |downed| downed.help);
                    "@prompt.help"
                }
                Task::Feed(_) => "@prompt.feed",
                Task::PickUp(_) => "@prompt.pick_up",
                Task::Nothing if carrying.logs == MOST_LOGS => "@prompt.full",
                Task::Nothing => "",
            }
            .into();
        }
        status.set_if_neq(now);
    }
}
