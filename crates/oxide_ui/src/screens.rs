//! Standard screens linked to the gameplay framework's states.
//!
//! With the [`StandardScreens`] resource (or [`StandardScreens::install`]):
//!
//! | state | screen |
//! |---|---|
//! | `GameState::MainMenu` | `main_menu` |
//! | `GameState::Paused` | `pause` |
//! | `GameState::MatchOver` | `match_over` |
//! | `InMatch` (match, pause, end) | `hud`, below the others |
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

use crate::root::{UiCommandsExt, UiMouseOnly, UiRoot, layers};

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
    .add_systems(OnEnter(InMatch), spawn_hud)
    .add_systems(Update, tour_controls);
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
    }
}

fn open(mut commands: Commands, document: Option<String>, state: GameState) {
    if let Some(document) = document {
        commands.open_screen(document).insert((StandardScreen, DespawnOnExit(state)));
    }
}

fn spawn_hud(mut commands: Commands, screens: Option<Res<StandardScreens>>) {
    if let Some(document) = screens.and_then(|s| s.hud.clone()) {
        commands.spawn((
            Name::new(format!("UI {document}")),
            UiRoot::new(document).with_layer(layers::HUD),
            StandardScreen,
            DespawnOnExit(InMatch),
        ));
    }
}
