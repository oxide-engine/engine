//! Schermate standard collegate agli stati del gameplay framework.
//!
//! Con la risorsa [`StandardScreens`] (o [`StandardScreens::install`]):
//!
//! | stato | schermata |
//! |---|---|
//! | `GameState::MainMenu` | `main_menu` |
//! | `GameState::Paused` | `pause` |
//! | `GameState::MatchOver` | `match_over` |
//! | `InMatch` (partita, pausa, fine) | `hud`, sotto le altre |
//!
//! I documenti predefiniti (`ui/screens/*.oxui`) sono incorporati in Oxide e
//! copiati nel Content dal template di gioco: si modificano lì (UI Editor) e
//! vincono sulle copie incorporate. Impostazioni, salvataggi e controlli si
//! aprono dai menu (`Open("ui/screens/settings.oxui")`).

use bevy::prelude::*;
use oxide_gameplay::flow::{GameState, InMatch};

use crate::root::{UiCommandsExt, UiRoot, layers};

pub const MAIN_MENU: &str = "ui/screens/main_menu.oxui";
pub const PAUSE: &str = "ui/screens/pause.oxui";
pub const SETTINGS: &str = "ui/screens/settings.oxui";
pub const SAVE_LOAD: &str = "ui/screens/save_load.oxui";
pub const MATCH_OVER: &str = "ui/screens/match_over.oxui";
pub const HUD: &str = "ui/screens/hud.oxui";

/// Quali documenti usare per le schermate standard (`None`: nessuna).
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
    /// Le schermate standard con i documenti predefiniti.
    pub fn install(app: &mut App) {
        app.insert_resource(Self::default());
    }
}

/// Marca le radici aperte da qui.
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
    .add_systems(OnEnter(InMatch), spawn_hud);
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
