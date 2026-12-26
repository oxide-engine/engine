//! Standard screens linked to the gameplay framework's states.
//!
//! With the [`StandardScreens`] resource (or [`StandardScreens::install`]):
//!
//! | state | screen |
//! |---|---|
//! | `GameState::MainMenu` | `main_menu` |
//! | `GameState::Paused` | `pause` |
//! | `GameState::MatchOver` | `match_over` |
//! | `InMatch` (match, pause, end) | `hud`, below the others, one for each player at this machine |
//!
//! A level with a `CameraTour` (a Camera Rail the player goes into with a key)
//! also gets the document of the tour, with or without `StandardScreens`.
//!
//! The default documents (`ui/screens/*.oxui`) are embedded in Oxide and
//! copied into the Content by the game template: they are edited there (UI Editor) and
//! win over the embedded copies. Settings, saves and controls
//! open from the menus (`Open("ui/screens/settings.oxui")`).

use bevy::prelude::*;
use oxide_gameplay::camera_tour::CameraTour;
use oxide_gameplay::flow::{GameState, InMatch};
use oxide_gameplay::player::{LocalPlayer, PlayerState};

use crate::root::{UiCommandsExt, UiMouseOnly, UiPlayer, UiRoot, layers};

pub const MAIN_MENU: &str = "ui/screens/main_menu.oxui";
pub const PAUSE: &str = "ui/screens/pause.oxui";
pub const SETTINGS: &str = "ui/screens/settings.oxui";
pub const SAVE_LOAD: &str = "ui/screens/save_load.oxui";
pub const MATCH_OVER: &str = "ui/screens/match_over.oxui";
pub const HUD: &str = "ui/screens/hud.oxui";

/// Which documents to use for the standard screens (`None`: none).
#[derive(Resource, Clone, Debug)]
pub struct StandardScreens {
    pub main_menu: Option<String>,
    pub pause: Option<String>,
    pub match_over: Option<String>,
    pub hud: Option<String>,
}

impl Default for StandardScreens {
    fn default() -> Self {
        Self {
            main_menu: Some(MAIN_MENU.into()),
            pause: Some(PAUSE.into()),
            match_over: Some(MATCH_OVER.into()),
            hud: Some(HUD.into()),
        }
    }
}

impl StandardScreens {
    /// The standard screens with the default documents.
    pub fn install(app: &mut App) {
        app.insert_resource(Self::default());
    }
}

/// Marks the roots opened from here.
#[derive(Component)]
pub struct StandardScreen;

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(OnEnter(GameState::MainMenu), |c: Commands, s: Option<Res<StandardScreens>>| {
        open(c, s.and_then(|s| s.main_menu.clone()), GameState::MainMenu)
    })
    .add_systems(OnEnter(GameState::Paused), |c: Commands, s: Option<Res<StandardScreens>>| {
        open(c, s.and_then(|s| s.pause.clone()), GameState::Paused)
    })
    .add_systems(OnEnter(GameState::MatchOver), |c: Commands, s: Option<Res<StandardScreens>>| {
        open(c, s.and_then(|s| s.match_over.clone()), GameState::MatchOver)
    })
    .add_systems(Update, (keep_huds.run_if(in_state(InMatch)), tour_controls));
}

/// The controls of a Camera Tour on the screen.
#[derive(Component)]
struct TourControls;

/// The document of the level's Camera Tour, while there is one.
fn tour_controls(
    tours: Query<(Entity, &CameraTour)>,
    mut shown: Query<(Entity, &mut UiRoot), With<TourControls>>,
    mut commands: Commands,
) {
    let document = tours.iter().min_by_key(|(entity, _)| *entity).map(|(_, tour)| &tour.document).filter(|document| !document.is_empty());
    match (document, shown.single_mut()) {
        (Some(document), Ok((_, mut root))) => {
            if root.document != *document {
                root.document.clone_from(document);
            }
        }
        (Some(document), Err(_)) => {
            commands.spawn_hud(document.clone()).insert((TourControls, UiMouseOnly, StandardScreen));
        }
        (None, Ok((root, _))) => commands.entity(root).despawn(),
        (None, Err(_)) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_no_access_conflicts() {
        IntoSystem::into_system(tour_controls).initialize(&mut World::new());
        IntoSystem::into_system(keep_huds).initialize(&mut World::new());
    }

    #[test]
    fn every_player_at_this_machine_has_a_hud() {
        let mut world = World::new();
        world.insert_resource(StandardScreens::default());
        let huds = |world: &mut World| {
            world.run_system_cached(keep_huds).unwrap();
            let mut found: Vec<Option<Entity>> = world.query_filtered::<Option<&UiPlayer>, With<StandardHud>>().iter(world).map(|player| player.map(|player| player.0)).collect();
            found.sort();
            found
        };
        assert_eq!(huds(&mut world), [None], "a match without anybody at this machine is watched");
        let first = world.spawn((PlayerState { number: 1, ..default() }, LocalPlayer::default())).id();
        world.spawn(PlayerState { number: 2, ..default() });
        assert_eq!(huds(&mut world), [Some(first)], "who plays elsewhere has theirs there");
        let second = world.spawn((PlayerState { number: 3, ..default() }, LocalPlayer::default())).id();
        let mut both = [Some(first), Some(second)];
        both.sort();
        assert_eq!(huds(&mut world), both);
        assert_eq!(huds(&mut world).len(), 2, "once each");
        world.despawn(second);
        assert_eq!(huds(&mut world), [Some(first)]);
        world.resource_mut::<StandardScreens>().hud = None;
        assert!(huds(&mut world).is_empty());
    }
}

fn open(mut commands: Commands, document: Option<String>, state: GameState) {
    if let Some(document) = document {
        commands.open_screen(document).insert((StandardScreen, DespawnOnExit(state)));
    }
}

/// The HUD of a player at this machine.
#[derive(Component)]
struct StandardHud;

/// One for each player who sits here: they come and go also in the middle of a match.
fn keep_huds(
    mut commands: Commands,
    screens: Option<Res<StandardScreens>>,
    players: Query<Entity, (With<LocalPlayer>, With<PlayerState>)>,
    mut huds: Query<(Entity, &mut UiRoot, Option<&UiPlayer>), With<StandardHud>>,
) {
    let document = screens.and_then(|s| s.hud.clone());
    let nobody = players.is_empty();
    let mut there: Vec<Option<Entity>> = Vec::new();
    for (entity, mut root, player) in &mut huds {
        let player = player.map(|player| player.0);
        let wanted = player.map_or(nobody, |player| players.contains(player));
        match document.as_ref().filter(|_| wanted && !there.contains(&player)) {
            Some(document) => {
                there.push(player);
                if root.document != *document {
                    root.document.clone_from(document);
                }
            }
            None => commands.entity(entity).despawn(),
        }
    }
    let Some(document) = document else { return };
    let wanted = players.iter().map(Some).chain(nobody.then_some(None));
    for player in wanted.filter(|player| !there.contains(player)) {
        let mut hud = commands.spawn((
            Name::new(format!("UI {document}")),
            UiRoot::new(document.clone()).with_layer(layers::HUD),
            StandardScreen,
            StandardHud,
            DespawnOnExit(InMatch),
        ));
        if let Some(player) = player {
            hud.insert(UiPlayer(player));
        }
    }
}
