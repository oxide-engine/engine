//! The menu: every way of playing starts from here, and this is all that differs between them.
//!
//! | Button | What it does |
//! |---|---|
//! | Play alone | one local player, and the match begins |
//! | Two on this screen | two local players: the engine divides the window |
//! | Host a game | the same, and others can join (`SessionRequest::Host`) |
//! | Find a game | the list of the matches (`LookForServers`), and `SessionRequest::Join` |
//!
//! The screens are `Content/ui/screens/*.oxui`. Their buttons send an `Event("name")`, which
//! arrives here; their fields write in [`Menu`], which is kept from one time to the next.

use bevy::prelude::*;
use oxide_runtime::EditorState;
use oxide_runtime::diagnostics::user_data_dir;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::multiplayer::online::{HostOptions, JoinOptions, LookForServers, Session, SessionRequest, SessionState, WhoIAm, address_at_home};
use oxide_runtime::ui::prelude::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::fire::Fire;
use crate::night::Camp;

/// What is written in the menu.
#[derive(Resource, Reflect, Serialize, Deserialize, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
#[serde(default)]
pub struct Menu {
    /// How the others see you.
    pub player: String,
    /// Of the game that is hosted.
    pub game: String,
    /// Passwords are not written in the file.
    #[serde(skip)]
    pub password: String,
    pub places: f32,
    /// A second player at this machine, while hosting.
    pub second_player: bool,
    /// Where to join, and with which password.
    pub address: String,
    #[serde(skip)]
    pub join_password: String,
}

impl Default for Menu {
    fn default() -> Self {
        Self {
            player: String::new(),
            game: String::new(),
            password: String::new(),
            places: 4.0,
            second_player: false,
            address: String::new(),
            join_password: String::new(),
        }
    }
}

/// How the connection goes, for the screens.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct Connection {
    /// Joining: nobody has answered yet, or the level is opening.
    pub joining: bool,
    pub hosting: bool,
    /// In a match that somebody else hosts.
    pub guest: bool,
    /// Why it did not work, or why it ended.
    pub error: String,
    /// What to tell to who wants to join from the next room.
    pub address: String,
    pub players: u32,
    pub places: u32,
    /// How many play at this machine.
    pub here: u32,
}

/// Where the menu is kept.
#[derive(Resource)]
struct MenuFile(PathBuf);

const MAIN_MENU: &str = "ui/screens/main_menu.oxui";
const JOINING: &str = "ui/screens/joining.oxui";

pub fn plugin(app: &mut App) {
    let file = user_data_dir("{{title}}").join("menu.ron");
    let menu: Menu = std::fs::read_to_string(&file).ok().and_then(|text| ron::from_str(&text).ok()).unwrap_or_default();
    app.insert_resource(menu)
        .insert_resource(MenuFile(file))
        .register_type::<Menu>()
        .init_resource::<Connection>()
        .register_type::<Connection>()
        .insert_resource(StandardScreens { main_menu: Some(MAIN_MENU.into()), ..default() })
        .add_input_context("menu_keys", 0, true)
        .add_input_action(ActionDef::new("pause", ActionKind::Button, "menu_keys").bind(KeyCode::Escape).bind(GamepadButton::Start).local())
        .add_systems(Startup, keep_the_name)
        .add_systems(PostUpdate, look_at_the_fire.before(TransformSystems::Propagate))
        .add_systems(Update, (buttons, pause, follow_the_connection, show_joining, keep_the_name.run_if(resource_changed::<Menu>)).chain());
}

/// Behind the menu there is the camp as the camera of the level sees it, also after a match.
fn look_at_the_fire(
    editor: Option<Res<EditorState>>,
    state: Res<State<GameState>>,
    mut cameras: Query<&mut Transform, With<Cameraman>>,
    mut view: Local<Option<Transform>>,
) {
    if editor.is_some_and(|editor| !editor.playing) {
        // The level is being edited, and its camera with it.
        *view = None;
    } else if *state.get() == GameState::MainMenu
        && let Some(mut camera) = cameras.iter_mut().next()
    {
        camera.set_if_neq(*view.get_or_insert(*camera));
    }
}

/// `LocalInput` has the keys of everybody at this machine: the second player can pause too.
fn pause(input: LocalInput, state: Res<State<GameState>>, mut flow: MessageWriter<GameFlow>) {
    if *state.get() == GameState::Playing && input.just_pressed("pause") {
        flow.write(GameFlow::Pause);
    }
}

#[allow(clippy::too_many_arguments)]
fn buttons(
    mut events: MessageReader<UiEvent>,
    menu: Res<Menu>,
    session: Res<Session>,
    mut here: ResMut<LocalPlayers>,
    mut flow: MessageWriter<GameFlow>,
    mut sessions: MessageWriter<SessionRequest>,
    mut look: MessageWriter<LookForServers>,
    (mut camp, torches): (ResMut<Camp>, Query<(Entity, &Fire)>),
    mut commands: Commands,
) {
    for event in events.read() {
        let mut begin = |players: u32| {
            here.0 = players;
            // A new camp: the torches of the last one are not here.
            *camp = Camp::default();
            for (torch, _) in torches.iter().filter(|(_, fire)| !fire.campfire) {
                commands.entity(torch).despawn();
            }
            flow.write(GameFlow::StartMatch);
        };
        match event.name.as_str() {
            "play_alone" | "start_all" => begin(1),
            "play_together" => begin(2),
            "host" => {
                sessions.write(SessionRequest::Host(hosting(&menu)));
                begin(1 + u32::from(menu.second_player));
            }
            // From the pause: who plays alone opens the door.
            "open_the_door" => {
                sessions.write(SessionRequest::Host(hosting(&menu)));
            }
            "close_the_door" => {
                sessions.write(SessionRequest::Leave);
            }
            // The list of the matches: those at home, and your servers (`servers.rs`).
            "look" => {
                look.write(LookForServers::default());
            }
            "join" if !menu.address.trim().is_empty() => {
                here.0 = 1;
                sessions.write(SessionRequest::Join(JoinOptions { address: menu.address.clone(), password: menu.join_password.clone(), ..default() }));
            }
            "stop_joining" => {
                sessions.write(SessionRequest::Leave);
            }
            "second_player" => here.0 = if here.0 == 1 { 2 } else { 1 },
            // In a match of somebody else one goes away; one's own ends for everybody.
            "leave" => {
                if session.state != SessionState::Offline {
                    sessions.write(SessionRequest::Leave);
                }
                flow.write(GameFlow::ToMenu);
            }
            _ => {}
        }
    }
}

fn hosting(menu: &Menu) -> HostOptions {
    HostOptions { name: menu.game.clone(), password: menu.password.clone(), max_players: menu.places.round().clamp(2.0, 8.0) as u32, ..default() }
}

fn follow_the_connection(
    session: Res<Session>,
    role: Res<Role>,
    players: Query<Has<LocalPlayer>, With<PlayerState>>,
    mut connection: ResMut<Connection>,
    mut home: Local<Option<String>>,
) {
    let hosting = session.state == SessionState::Hosting;
    if !hosting {
        *home = None;
    }
    let address = if hosting { home.get_or_insert_with(|| address_at_home().map(|ip| ip.to_string()).unwrap_or_default()).clone() } else { String::new() };
    connection.set_if_neq(Connection {
        joining: matches!(session.state, SessionState::Connecting | SessionState::Loading),
        hosting,
        guest: *role == Role::Client,
        error: in_words(&session.error),
        address,
        players: players.iter().count() as u32,
        places: session.max_players,
        here: players.iter().filter(|here| *here).count() as u32,
    });
}

/// What the engine says went wrong, as a key of `Content/ui/locale` when we have words for it.
fn in_words(error: &str) -> String {
    let known = [
        ("nobody answered", "@error.nobody"),
        ("the match is full", "@error.full"),
        ("the two games are not", "@error.version"),
        ("this player is already", "@error.already"),
        ("the match was closed", "@error.closed"),
        ("the connection was lost", "@error.lost"),
        ("another program, maybe another match", "@error.port"),
    ];
    match known.iter().find(|(begins, _)| error.starts_with(begins)) {
        Some((_, key)) => (*key).to_owned(),
        None => error.to_owned(),
    }
}

/// "Joining…" is over the list until the match is on the screen, or there is a reason why not.
fn show_joining(connection: Res<Connection>, shown: Query<(Entity, &UiRoot)>, mut commands: Commands) {
    if !connection.is_changed() {
        return;
    }
    let there = shown.iter().find(|(_, root)| root.document == JOINING).map(|(entity, _)| entity);
    match (connection.joining, there) {
        (true, None) => {
            commands.open_screen(JOINING);
        }
        (false, Some(screen)) => commands.entity(screen).despawn(),
        _ => {}
    }
}

/// The name goes to whoever hosts, and what was written is there the next time.
fn keep_the_name(menu: Res<Menu>, file: Res<MenuFile>, mut who: ResMut<WhoIAm>) {
    let name = menu.player.trim();
    if !name.is_empty() && who.name != name {
        who.name = name.to_owned();
    }
    let Ok(text) = ron::ser::to_string_pretty(&*menu, default()) else { return };
    if std::fs::read_to_string(&file.0).is_ok_and(|kept| kept == text) || *menu == Menu::default() {
        return;
    }
    let written = file.0.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file.0, text));
    if let Err(err) = written {
        warn!("the menu cannot be kept in {}: {err}", file.0.display());
    }
}
