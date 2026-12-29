//! Game states and match rules (game mode).
//!
//! - [`GameState`] is a Bevy `States`: main menu, in game, paused,
//!   match over. `InMatch` (computed) is true for all states
//!   inside a match, pause included.
//! - [`GameMode`] is the rules declared as data: time limit,
//!   score to win, lives, wait before respawning.
//! - [`MatchState`] is the state of the match in progress: time, points, outcome. The
//!   score and the lives of each player are on their [`PlayerState`].
//! - Every player gets a character on a [`PlayerStart`]: either the game's
//!   [`PlayerSpawner`] creates it, or (without a spawner) the [`PlayerPawn`]
//!   already in the level is moved there. Who joins later gets one too.
//! - In the editor a match belongs to one Play: it begins there (at the menu, or
//!   playing with `start_in_menu: false`), and Stop ends it.
//! - The game drives the flow with the [`GameFlow`] message and listens to the
//!   [`MatchStarted`] and [`MatchEnded`] events (observers).
//!
//! Gameplay systems go in [`GameplaySystems`]: they run only in a match that is not
//! stopped. In `FixedUpdate` they are the rules of the game, and run where it is decided
//! what happens: not on a machine that joined somebody else's match. In `Update` they are
//! what it looks like, and run on every machine.

use crate::character::game_running;
use crate::player::{ControlledBy, Controls, LocalPlayer, PlayerState};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use oxide_net::{Role, ShareAppExt, has_authority};
use oxide_remote::editor::EditorState;
use serde::{Deserialize, Serialize};

/// Where in the flow the game is.
#[derive(States, Reflect, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[reflect(Default)]
pub enum GameState {
    /// Main menu: no match.
    #[default]
    MainMenu,
    /// Match in progress.
    Playing,
    /// Match paused: virtual time is stopped.
    Paused,
    /// Match over (won or lost), waiting to start again.
    MatchOver,
}

/// True inside a match: in game, paused or when the match is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InMatch;

impl ComputedStates for InMatch {
    type SourceStates = GameState;

    fn compute(state: GameState) -> Option<Self> {
        (state != GameState::MainMenu).then_some(InMatch)
    }
}

/// Outcome of a match.
#[derive(Reflect, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchResult {
    Won,
    #[default]
    Lost,
}

/// The rules of the match.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct GameMode {
    pub name: String,
    /// Maximum duration in seconds (0 = no limit).
    pub time_limit_secs: f32,
    /// Outcome when time runs out.
    pub on_time_up: MatchResult,
    /// Points to win (0 = the game decides the victory).
    pub score_to_win: i64,
    /// Lives of each player; when nobody has any left the match is lost (0 = infinite).
    pub lives: u32,
    /// Wait before respawning after a death.
    pub respawn_delay_secs: f32,
    /// Starts from the main menu (false: enters the match right away).
    pub start_in_menu: bool,
    /// What a pause does.
    pub pause: PauseRule,
    /// A server with nobody in it stands still: the time of the match does not pass and its
    /// rules do not run until somebody comes. Off for a world that goes on by itself.
    pub waits_for_players: bool,
}

/// Whether a pause stops the time of the match.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default)]
pub enum PauseRule {
    /// As long as nobody else plays: with others it is only the menu of who asked for it.
    #[default]
    WhenAlone,
    /// For everybody.
    Always,
    Never,
}

impl Default for GameMode {
    fn default() -> Self {
        Self {
            name: "Default".into(),
            time_limit_secs: 0.0,
            on_time_up: MatchResult::Lost,
            score_to_win: 0,
            lives: 1,
            respawn_delay_secs: 1.0,
            start_in_menu: true,
            pause: PauseRule::WhenAlone,
            waits_for_players: true,
        }
    }
}

/// The state of the match in progress.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct MatchState {
    /// How many matches have started (changes with every new match).
    pub match_index: u32,
    /// Game seconds (virtual time, pause does not count).
    pub elapsed_secs: f32,
    /// Of everybody together.
    pub score: i64,
    pub result: Option<MatchResult>,
    /// Why it ended ("time up", "all coins", ...).
    pub reason: String,
    /// The game state, copied here so that it is saved and survives
    /// the hot-restart along with the rest.
    pub state: GameState,
}

impl MatchState {
    /// Seconds left, if there is a limit.
    pub fn time_left(&self, mode: &GameMode) -> Option<f32> {
        (mode.time_limit_secs > 0.0).then(|| (mode.time_limit_secs - self.elapsed_secs).max(0.0))
    }
}

/// Where the players spawn. With several points those with the lowest `order` are used, one
/// for each player; who finds none free starts next to another.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
#[require(Transform)]
pub struct PlayerStart {
    pub order: i32,
    /// The actor the player is made from, by path or by name (`characters/player.oxactor`).
    /// Empty: the game's [`PlayerSpawner`], or the [`PlayerPawn`] already in the level.
    pub actor: String,
}

/// The player's character. If no [`PlayerStart`] names an actor and the game does not
/// register a [`PlayerSpawner`], the entities with this component are moved back to the
/// [`PlayerStart`] at every new match and after every death.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct PlayerPawn;

/// Entities that belong to a match: they are destroyed when the match
/// restarts or when going back to the menu.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct MatchScoped;

type SpawnFn = dyn Fn(&mut Commands, Transform) -> Entity + Send + Sync;

/// Creates the player's character at the given position. The entity also gets
/// [`PlayerPawn`] and [`MatchScoped`].
#[derive(Resource)]
pub struct PlayerSpawner(pub Box<SpawnFn>);

impl PlayerSpawner {
    pub fn new(spawn: impl Fn(&mut Commands, Transform) -> Entity + Send + Sync + 'static) -> Self {
        Self(Box::new(spawn))
    }
}

type SpawnActorFn = dyn Fn(&mut Commands, &str, Transform) -> Entity + Send + Sync;

type SpawnLikeFn = dyn Fn(&mut Commands, Entity, Transform) -> Entity + Send + Sync;

/// How characters are made from actors: the runtime, which knows the actors, gives it.
#[derive(Resource)]
pub struct PlayerActorSpawner {
    /// From the actor of a [`PlayerStart`], by path or by name.
    by_name: Box<SpawnActorFn>,
    /// Another one like a character of the level, for the players after the first.
    like: Option<Box<SpawnLikeFn>>,
}

impl PlayerActorSpawner {
    pub fn new(spawn: impl Fn(&mut Commands, &str, Transform) -> Entity + Send + Sync + 'static) -> Self {
        Self { by_name: Box::new(spawn), like: None }
    }

    pub fn like(mut self, spawn: impl Fn(&mut Commands, Entity, Transform) -> Entity + Send + Sync + 'static) -> Self {
        self.like = Some(Box::new(spawn));
        self
    }
}

/// Where a character of the level was when Play, or the level, began.
#[derive(Component, Clone, Copy)]
struct PutAt(Transform);

fn remember_places(pawns: Query<(Entity, &Transform), (With<PlayerPawn>, Without<MatchScoped>, Without<PutAt>)>, mut commands: Commands) {
    for (pawn, place) in &pawns {
        commands.entity(pawn).try_insert(PutAt(*place));
    }
}

fn forget_places(pawns: Query<Entity, With<PutAt>>, mut commands: Commands) {
    for pawn in &pawns {
        commands.entity(pawn).try_remove::<PutAt>();
    }
}

/// Game flow commands.
#[derive(Message, Clone, Debug, PartialEq)]
pub enum GameFlow {
    /// New match (from the menu, or restarts the one in progress).
    StartMatch,
    Pause,
    Resume,
    TogglePause,
    /// Goes back to the main menu and closes the match.
    ToMenu,
    /// End of the match decided by the game.
    End { result: MatchResult, reason: String },
    /// This player died (the [`PlayerState`] or their character; `None`: who plays here): they lose
    /// a life, and get another character or, without lives, watch the others.
    PlayerDied(Option<Entity>),
    /// Points, also negative, for the match and for the player who made them (the
    /// [`PlayerState`] or their character), if it was one.
    AddScore { points: i64, player: Option<Entity> },
}

/// A match has started (observer): the game puts its state back in order.
#[derive(Event, Clone, Debug)]
pub struct MatchStarted {
    pub match_index: u32,
}

/// The match is over (observer).
#[derive(Event, Clone, Debug)]
pub struct MatchEnded {
    pub result: MatchResult,
    pub reason: String,
}

/// The gameplay systems: only during a match, and in `FixedUpdate` only where it is decided
/// what happens (see the module).
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct GameplaySystems;

/// Flow handling, in `Update` before [`GameplaySystems`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct GameFlowSystems;

/// Remembers whether we set the virtual time pause ourselves: the editor
/// uses the same time for its pause and must not be disturbed.
#[derive(Resource, Default)]
struct PausedByFlow(bool);

/// The rules of the match run: it is being played, or somebody has the menu of the pause
/// open while the others play on.
pub fn rules_run(state: Option<Res<State<GameState>>>, mode: Option<Res<GameMode>>, role: Option<Res<Role>>, players: Query<(), With<PlayerState>>) -> bool {
    if nobody_is_here(mode.as_deref(), role.as_deref(), players.is_empty()) {
        return false;
    }
    match state.map(|state| *state.get()) {
        None | Some(GameState::Playing) => true,
        Some(GameState::Paused) => mode.is_some_and(|mode| !pause_stops_time(&mode, role.as_deref(), players.iter().count())),
        _ => false,
    }
}

/// On a dedicated server where nobody plays, and that waits for its players
/// ([`GameMode::waits_for_players`]).
pub fn server_is_empty(mode: Option<Res<GameMode>>, role: Option<Res<Role>>, players: Query<(), With<PlayerState>>) -> bool {
    nobody_is_here(mode.as_deref(), role.as_deref(), players.is_empty())
}

fn nobody_is_here(mode: Option<&GameMode>, role: Option<&Role>, empty: bool) -> bool {
    empty && role == Some(&Role::Server) && mode.is_some_and(|mode| mode.waits_for_players)
}

fn pause_stops_time(mode: &GameMode, role: Option<&Role>, players: usize) -> bool {
    match mode.pause {
        PauseRule::Always => true,
        PauseRule::Never => false,
        PauseRule::WhenAlone => role.is_none_or(|role| role.has_authority()) && players <= 1,
    }
}

/// The match has no player yet.
#[derive(Resource, Default, Clone, Copy, PartialEq, Debug)]
enum PlayerDue {
    #[default]
    No,
    /// It began before the level was there: the player is made when its
    /// [`PlayerStart`] arrives.
    WithTheLevel,
    /// It began with Simulate: the player comes when the user possesses it.
    WhenPossessed,
}

/// The editor runs the level without a player.
fn simulating(editor: &Option<Res<EditorState>>) -> bool {
    editor.as_ref().is_some_and(|editor| editor.playing && editor.simulating)
}

pub(crate) fn plugin(app: &mut App) {
    crate::net_core(app);
    if !app.is_plugin_added::<bevy::state::app::StatesPlugin>() {
        app.add_plugins(bevy::state::app::StatesPlugin);
    }
    app.init_state::<GameState>()
        .add_computed_state::<InMatch>()
        .init_resource::<GameMode>()
        .init_resource::<MatchState>()
        .init_resource::<PausedByFlow>()
        .init_resource::<PlayerDue>()
        .add_message::<GameFlow>()
        .share_resource::<GameMode>()
        .share_resource::<MatchState>()
        .configure_sets(Update, GameFlowSystems.before(GameplaySystems))
        .configure_sets(Update, GameplaySystems.run_if(rules_run))
        .configure_sets(FixedUpdate, GameplaySystems.run_if(rules_run).run_if(has_authority))
        .add_systems(
            Update,
            (
                follow_play,
                sync_restored_state.run_if(game_running),
                handle_flow,
                (tick_match, respawn_players, make_late_players).chain().run_if(has_authority),
                mirror_state.run_if(has_authority),
            )
                .chain()
                .in_set(GameFlowSystems),
        )
        .add_systems(PreUpdate, (remember_places.run_if(game_running), forget_places.run_if(not(game_running))))
        .add_systems(OnEnter(GameState::Paused), pause_time)
        .add_systems(Update, others_do_not_wait.run_if(in_state(GameState::Paused)).after(GameFlowSystems))
        .add_systems(OnExit(GameState::Paused), resume_time);
}

/// The match of a game without a menu begins with the game, or with Play in the
/// editor. Stop goes back to the beginning, so that the next Play is a new game:
/// what the match made is gone with the rest of what Play made.
fn follow_play(
    editor: Option<Res<EditorState>>,
    mode: Res<GameMode>,
    mut was_running: Local<bool>,
    mut flow: MessageWriter<GameFlow>,
    (mut matches, mut next): (ResMut<MatchState>, ResMut<NextState<GameState>>),
    (mut paused, mut due): (ResMut<PausedByFlow>, ResMut<PlayerDue>),
    mut players: Query<&mut PlayerState>,
) {
    let running = game_running(editor);
    if std::mem::replace(&mut *was_running, running) == running {
        return;
    }
    if running {
        if !mode.start_in_menu {
            flow.write(GameFlow::StartMatch);
        }
        return;
    }
    // The time stands still in the editor: leaving the pause must not start it.
    paused.0 = false;
    *due = PlayerDue::No;
    *matches = MatchState { match_index: matches.match_index, ..default() };
    for mut player in &mut players {
        (player.score, player.lives_left, player.respawn_in) = (0, 0, None);
    }
    next.set(GameState::MainMenu);
}

/// After a hot-restart or a load `MatchState.state` may say a state
/// different from the real one: the saved one wins.
fn sync_restored_state(
    matches: Res<MatchState>,
    state: Res<State<GameState>>,
    mut next: ResMut<NextState<GameState>>,
    mut last_seen: Local<Option<GameState>>,
) {
    if matches.is_changed() && *last_seen != Some(matches.state) && matches.state != *state.get() {
        info!("flow: state restored {:?}", matches.state);
        next.set(matches.state);
    }
    *last_seen = Some(matches.state);
}

/// A player by their own entity or by that of their character; without one, the first at
/// this machine.
fn player_of(who: Option<Entity>, players: &Query<(Entity, &mut PlayerState, Option<&Controls>, Has<LocalPlayer>)>, pawns: &Pawns) -> Option<Entity> {
    match who {
        Some(who) if players.contains(who) => Some(who),
        Some(pawn) => pawns.get(pawn).ok()?.3.map(|controlled| controlled.0),
        None => players.iter().filter(|(.., local)| *local).min_by_key(|(_, player, ..)| player.number).map(|(entity, ..)| entity),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_flow(
    mut commands: Commands,
    mut messages: MessageReader<GameFlow>,
    mode: Res<GameMode>,
    mut matches: ResMut<MatchState>,
    state: Res<State<GameState>>,
    mut next: ResMut<NextState<GameState>>,
    scoped: Query<(Entity, Has<PlayerPawn>), With<MatchScoped>>,
    mut placing: Placing,
    mut players: Query<(Entity, &mut PlayerState, Option<&Controls>, Has<LocalPlayer>)>,
    (mut due, editor, role, mut away): (ResMut<PlayerDue>, Option<Res<EditorState>>, Res<Role>, Option<ResMut<crate::save::AwayPlayers>>),
) {
    // The state "after" this frame's commands, for commands in a row.
    let mut current = *state.get();
    for message in messages.read() {
        // In somebody else's match one opens and closes one's own menu, and no more.
        if !role.has_authority() && !matches!(message, GameFlow::Pause | GameFlow::Resume | GameFlow::TogglePause) {
            debug!("flow: {message:?} is for whoever hosts the match");
            continue;
        }
        match message {
            GameFlow::StartMatch => {
                for (entity, _) in &scoped {
                    commands.entity(entity).despawn();
                }
                if let Some(away) = &mut away {
                    crate::save::forget(away);
                }
                let index = matches.match_index + 1;
                *matches = MatchState { match_index: index, ..default() };
                for (_, mut player, ..) in &mut players {
                    (player.score, player.lives_left, player.respawn_in) = (0, mode.lives, None);
                }
                *due = if simulating(&editor) {
                    PlayerDue::WhenPossessed
                } else {
                    let everybody = in_order(players.iter().map(|(entity, player, controls, _)| (player.number, entity, controls)));
                    let placed = everybody.iter().filter(|(number, player, pawn)| placing.place(&mut commands, *number, *player, *pawn, true)).count();
                    if placed < everybody.len() { PlayerDue::WithTheLevel } else { PlayerDue::No }
                };
                current = GameState::Playing;
                next.set(current);
                info!("flow: match {index} ({})", mode.name);
                commands.trigger(MatchStarted { match_index: index });
            }
            GameFlow::Pause | GameFlow::TogglePause if current == GameState::Playing => {
                current = GameState::Paused;
                next.set(current);
            }
            GameFlow::Resume | GameFlow::TogglePause if current == GameState::Paused => {
                current = GameState::Playing;
                next.set(current);
            }
            GameFlow::ToMenu => {
                for (entity, _) in &scoped {
                    commands.entity(entity).despawn();
                }
                matches.result = None;
                *due = PlayerDue::No;
                current = GameState::MainMenu;
                next.set(current);
            }
            GameFlow::End { result, reason } if matches!(current, GameState::Playing | GameState::Paused) => {
                end_match(&mut commands, &mut matches, &mut players, &mut next, *result, reason.clone());
                current = GameState::MatchOver;
            }
            GameFlow::PlayerDied(who) if matches!(current, GameState::Playing | GameState::Paused) => {
                let Some(who) = player_of(*who, &players, &placing.pawns) else { continue };
                let Ok((_, mut player, controls, _)) = players.get_mut(who) else { continue };
                let theirs: Vec<Entity> = controls.into_iter().flat_map(Controls::iter).collect();
                if player.respawn_in.is_some() || (mode.lives > 0 && player.lives_left == 0) {
                    continue;
                }
                player.lives_left = player.lives_left.saturating_sub(1);
                let out = mode.lives > 0 && player.lives_left == 0;
                player.respawn_in = (!out).then_some(mode.respawn_delay_secs);
                if out && players.iter().all(|(_, player, ..)| player.lives_left == 0) {
                    end_match(&mut commands, &mut matches, &mut players, &mut next, MatchResult::Lost, "no lives left".into());
                    current = GameState::MatchOver;
                    continue;
                }
                // One made for the match goes; one of the level stays (it is only moved).
                for pawn in theirs.into_iter().filter(|pawn| scoped.contains(*pawn)) {
                    commands.entity(pawn).despawn();
                }
            }
            GameFlow::AddScore { points, player } if current == GameState::Playing || current == GameState::Paused => {
                matches.score += points;
                if player.is_some()
                    && let Some(who) = player_of(*player, &players, &placing.pawns)
                    && let Ok((_, mut player, ..)) = players.get_mut(who)
                {
                    player.score += points;
                }
                if mode.score_to_win > 0 && matches.score >= mode.score_to_win {
                    end_match(&mut commands, &mut matches, &mut players, &mut next, MatchResult::Won, "score reached".into());
                    current = GameState::MatchOver;
                }
            }
            _ => {}
        }
    }
}

fn end_match(
    commands: &mut Commands,
    matches: &mut MatchState,
    players: &mut Query<(Entity, &mut PlayerState, Option<&Controls>, Has<LocalPlayer>)>,
    next: &mut NextState<GameState>,
    result: MatchResult,
    reason: String,
) {
    info!("flow: match over, {result:?} ({reason})");
    matches.result = Some(result);
    matches.reason = reason.clone();
    for (_, mut player, ..) in players {
        if player.respawn_in.is_some() {
            player.respawn_in = None;
        }
    }
    next.set(GameState::MatchOver);
    commands.trigger(MatchEnded { result, reason });
}

/// The characters: where they are, whether the match made them (or they are in the level),
/// and who moves them.
type Pawns<'w, 's> = Query<'w, 's, (Entity, &'static mut Transform, Has<MatchScoped>, Option<&'static ControlledBy>, Option<&'static PutAt>), With<PlayerPawn>>;

/// Everybody by number: with their entity and the character they have.
fn in_order<'a>(players: impl Iterator<Item = (u32, Entity, Option<&'a Controls>)>) -> Vec<(u32, Entity, Option<Entity>)> {
    let mut all: Vec<_> = players.map(|(number, entity, controls)| (number, entity, controls.and_then(Controls::pawn))).collect();
    all.sort_unstable_by_key(|(number, entity, _)| (*number, *entity));
    all
}

/// Two characters on the same start stand this far apart (m).
const SIDE_BY_SIDE: f32 = 1.2;

/// The `round`-th place around one that is taken; 0 is the place itself.
fn next_to(place: Transform, round: usize) -> Transform {
    if round == 0 {
        return place;
    }
    // Six fit in the first ring.
    let ring = 1 + (round - 1) / 6;
    let angle = (round - 1) as f32 * std::f32::consts::TAU / 6.0;
    let aside = place.rotation * Vec3::new(angle.sin(), angle.cos(), 0.0) * SIDE_BY_SIDE * ring as f32;
    Transform { translation: place.translation + aside, ..place }
}

/// Where everybody starts and comes back in this match, in the place of the Player Starts: the
/// editor plays from a point of the level. The actor is still that of the starts.
#[derive(Resource, Clone, Copy, Debug)]
pub struct PlayFrom(pub Transform);

/// Giving a character to a player.
#[derive(SystemParam)]
struct Placing<'w, 's> {
    from: Option<Res<'w, PlayFrom>>,
    spawner: Option<Res<'w, PlayerSpawner>>,
    actors: Option<Res<'w, PlayerActorSpawner>>,
    starts: Query<'w, 's, (&'static PlayerStart, &'static GlobalTransform)>,
    pawns: Pawns<'w, 's>,
}

impl Placing<'_, '_> {
    /// The start of the player with this number, and how far from it they stand.
    fn start(&self, number: u32) -> Option<(String, Transform)> {
        let start = self.own_start(number);
        let Some(from) = &self.from else { return start };
        Some((start.map_or_else(String::new, |(actor, _)| actor), next_to(from.0, number.saturating_sub(1) as usize)))
    }

    fn own_start(&self, number: u32) -> Option<(String, Transform)> {
        let lowest = self.starts.iter().map(|(start, _)| start.order).min()?;
        let mut here: Vec<(&PlayerStart, Transform)> =
            self.starts.iter().filter(|(start, _)| start.order == lowest).map(|(start, place)| (start, place.compute_transform())).collect();
        // By place: the same on every run, and for everybody.
        here.sort_by(|(_, a), (_, b)| a.translation.to_array().partial_cmp(&b.translation.to_array()).unwrap_or(std::cmp::Ordering::Equal));
        let index = number.saturating_sub(1) as usize;
        let (start, mut place) = here[index % here.len()];
        place = next_to(place, index / here.len());
        Some((start.actor.clone(), place))
    }

    /// Where the player with this number stands in a level without a start: around the
    /// character that the level has.
    fn beside(&self, number: u32) -> Option<(Entity, Transform)> {
        let (first, place) = self.pawns.iter().filter(|(_, _, scoped, ..)| !scoped).map(|(entity, at, .., put)| (entity, put.map_or(*at, |put| put.0))).min_by_key(|(entity, _)| *entity)?;
        Some((first, next_to(place, number.saturating_sub(1) as usize)))
    }

    /// Gives a player their character. False if there is nothing to give yet. `anew`: one
    /// that the level has goes back to the start; else it stays where it is.
    fn place(&mut self, commands: &mut Commands, number: u32, player: Entity, pawn: Option<Entity>, anew: bool) -> bool {
        let start = self.start(number);
        let made = match (&start, &self.actors, &self.spawner) {
            (Some((actor, at)), Some(actors), _) if !actor.is_empty() => {
                if number == 1 && self.pawns.iter().any(|(_, _, scoped, controlled, _)| !scoped && controlled.is_none_or(|by| by.0 == player)) {
                    warn!("the level has a player of its own and its Player Start makes another one: the first is not used. Delete it, or clear the actor of the Player Start");
                }
                // The size is the actor's.
                Some((actors.by_name)(commands, actor, at.with_scale(Vec3::ONE)))
            }
            (start, _, Some(spawner)) => Some((spawner.0)(commands, start.as_ref().map_or_else(Transform::default, |(_, at)| *at))),
            _ => None,
        };
        if let Some(made) = made {
            if let Some(level) = pawn.filter(|pawn| self.pawns.get(*pawn).is_ok_and(|(_, _, scoped, ..)| !scoped)) {
                commands.entity(level).remove::<ControlledBy>();
            }
            commands.entity(made).insert((PlayerPawn, MatchScoped, ControlledBy(player)));
            return true;
        }
        // The one in the level: theirs, or one that nobody has.
        let theirs = pawn.or_else(|| self.pawns.iter().filter(|(_, _, _, controlled, _)| controlled.is_none()).map(|(entity, ..)| entity).min());
        let Some(theirs) = theirs else {
            // Somebody has it already: another one like it.
            let Some((first, beside)) = self.beside(number) else { return false };
            let Some(like) = self.actors.as_ref().and_then(|actors| actors.like.as_ref()) else {
                warn_once!("only the first player has a character: a Player Start with an actor gives one to everybody");
                return true;
            };
            let at = start.map_or(beside, |(_, at)| at);
            let made = like(commands, first, at.with_scale(Vec3::ONE));
            commands.entity(made).insert((PlayerPawn, MatchScoped, ControlledBy(player)));
            return true;
        };
        commands.entity(theirs).insert(ControlledBy(player));
        // In a level without a `PlayerStart` the player starts where it was put.
        if anew
            && let Ok((_, mut transform, _, _, put)) = self.pawns.get_mut(theirs)
            && let Some(at) = start.map(|(_, at)| at).or(put.map(|put| put.0))
        {
            transform.translation = at.translation;
            transform.rotation = at.rotation;
        }
        true
    }
}

fn tick_match(
    time: Res<Time>,
    state: Res<State<GameState>>,
    mode: Res<GameMode>,
    (role, players): (Res<Role>, Query<(), With<PlayerState>>),
    mut matches: ResMut<MatchState>,
    mut flow: MessageWriter<GameFlow>,
) {
    let still = nobody_is_here(Some(&mode), Some(&role), players.is_empty());
    if !matches!(state.get(), GameState::Playing | GameState::Paused) || time.delta_secs() == 0.0 || still {
        return;
    }
    matches.elapsed_secs += time.delta_secs();
    if mode.time_limit_secs > 0.0 && matches.elapsed_secs >= mode.time_limit_secs && matches.result.is_none() {
        flow.write(GameFlow::End { result: mode.on_time_up, reason: "time up".into() });
    }
}

fn respawn_players(
    mut commands: Commands,
    time: Res<Time>,
    state: Res<State<GameState>>,
    mut players: Query<(Entity, &mut PlayerState, Option<&Controls>)>,
    mut placing: Placing,
) {
    if !matches!(state.get(), GameState::Playing | GameState::Paused) {
        return;
    }
    let mut back = Vec::new();
    for (entity, mut player, controls) in &mut players {
        let Some(left) = player.respawn_in else { continue };
        let left = left - time.delta_secs();
        player.respawn_in = (left > 0.0).then_some(left);
        if left <= 0.0 {
            back.push((player.number, entity, controls.and_then(Controls::pawn)));
        }
    }
    for (number, player, pawn) in back {
        placing.place(&mut commands, number, player, pawn, true);
    }
}

/// Another level in the middle of a match: the characters of the old one are gone with it,
/// and everybody gets one at the starts of this one.
pub(crate) fn level_opened(world: &mut World) {
    // It was a point of the other one.
    world.remove_resource::<PlayFrom>();
    let playing = world.get_resource::<State<GameState>>().is_some_and(|state| matches!(state.get(), GameState::Playing | GameState::Paused));
    if playing {
        players_are_due(world);
    }
}

/// Whoever has no character gets one as soon as a match goes on: also the one of a saved
/// world that is opened from the menu.
pub(crate) fn players_are_due(world: &mut World) {
    if let Some(mut due) = world.get_resource_mut::<PlayerDue>().filter(|due| **due == PlayerDue::No) {
        *due = PlayerDue::WithTheLevel;
    }
}

/// Who has no character although the match goes on: the user possesses it after Simulate,
/// the level arrived later, or somebody joined.
fn make_late_players(
    mut commands: Commands,
    mut due: ResMut<PlayerDue>,
    mode: Res<GameMode>,
    state: Res<State<GameState>>,
    editor: Option<Res<EditorState>>,
    mut players: Query<(Entity, &mut PlayerState, Option<&Controls>)>,
    mut placing: Placing,
) {
    if !matches!(state.get(), GameState::Playing | GameState::Paused) || simulating(&editor) {
        return;
    }
    let mut possessed = false;
    // Somebody who joins starts with what everybody started with.
    let mut joined = false;
    for (_, mut player, _) in &mut players {
        if player.is_added() {
            joined = true;
            if mode.lives > 0 && player.lives_left == 0 {
                player.lives_left = mode.lives;
            }
        }
    }
    match *due {
        PlayerDue::No if !joined => return,
        PlayerDue::No | PlayerDue::WithTheLevel => {}
        PlayerDue::WhenPossessed => possessed = true,
    }
    *due = PlayerDue::No;
    let waiting = in_order(players.iter().filter(|(_, player, controls)| controls.is_none() && player.respawn_in.is_none() && (mode.lives == 0 || player.lives_left > 0)).map(|(entity, player, controls)| (player.number, entity, controls)));
    for (number, player, pawn) in waiting {
        // A character that came with the level is already where it was put.
        if !placing.place(&mut commands, number, player, pawn, possessed) {
            *due = PlayerDue::WithTheLevel;
        }
    }
}

fn mirror_state(state: Res<State<GameState>>, next: Res<NextState<GameState>>, time: Res<Time<Virtual>>, role: Res<Role>, mut matches: ResMut<MatchState>) {
    let current = match next.as_ref() {
        NextState::Pending(pending) | NextState::PendingIfDifferent(pending) => *pending,
        NextState::Unchanged => *state.get(),
    };
    // Whoever hosts has the menu open, and the others play on: for them there is no pause.
    let current = if current == GameState::Paused && role.is_online() && !time.is_paused() { GameState::Playing } else { current };
    if matches.state != current {
        matches.state = current;
    }
}

fn pause_time(mut time: ResMut<Time<Virtual>>, mut ours: ResMut<PausedByFlow>, mode: Res<GameMode>, role: Res<Role>, players: Query<(), With<PlayerState>>) {
    ours.0 = !time.is_paused() && pause_stops_time(&mode, Some(&role), players.iter().count());
    if ours.0 {
        time.pause();
    }
}

/// Somebody joined while the match stood still.
fn others_do_not_wait(time: ResMut<Time<Virtual>>, ours: ResMut<PausedByFlow>, mode: Res<GameMode>, role: Res<Role>, players: Query<(), With<PlayerState>>) {
    if ours.0 && !pause_stops_time(&mode, Some(&role), players.iter().count()) {
        resume_time(time, ours);
    }
}

fn resume_time(mut time: ResMut<Time<Virtual>>, mut ours: ResMut<PausedByFlow>) {
    if std::mem::take(&mut ours.0) {
        time.unpause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    fn app(mode: GameMode) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(100)))
            .insert_resource(mode)
            .add_plugins((crate::input::plugin, crate::player::plugin, plugin));
        app.world_mut().spawn((PlayerStart::default(), Transform::from_xyz(1.0, 0.0, 2.0), GlobalTransform::from_xyz(1.0, 0.0, 2.0)));
        app.update();
        app
    }

    fn state(app: &App) -> GameState {
        *app.world().resource::<State<GameState>>().get()
    }

    fn send(app: &mut App, flow: GameFlow) {
        app.world_mut().write_message(flow);
        app.update();
        app.update();
    }

    fn points(points: i64) -> GameFlow {
        GameFlow::AddScore { points, player: None }
    }

    fn lives(app: &mut App) -> u32 {
        app.world_mut().query::<&PlayerState>().iter(app.world()).map(|player| player.lives_left).sum()
    }

    fn spawner() -> PlayerActorSpawner {
        PlayerActorSpawner::new(|commands, actor, at| commands.spawn((Name::new(actor.to_owned()), at)).id())
    }

    fn made(app: &mut App) -> Vec<Vec3> {
        app.world_mut().query_filtered::<&Transform, (With<PlayerPawn>, With<MatchScoped>)>().iter(app.world()).map(|at| at.translation).collect()
    }

    #[test]
    fn every_play_is_a_new_game() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(GameMode { start_in_menu: false, ..default() })
            .insert_resource(EditorState::default())
            .insert_resource(spawner())
            .add_plugins((crate::input::plugin, crate::player::plugin, plugin));
        let at = Transform::from_xyz(1.0, 0.0, 2.0);
        app.world_mut().spawn((PlayerStart { actor: "hero".into(), ..default() }, at, GlobalTransform::from(at)));
        app.update();
        app.update();
        assert_eq!((state(&app), made(&mut app).len()), (GameState::MainMenu, 0), "nothing begins while the level is edited");
        for play in 1..=2 {
            app.world_mut().resource_mut::<EditorState>().playing = true;
            app.update();
            app.update();
            assert_eq!((state(&app), made(&mut app)), (GameState::Playing, vec![at.translation]), "play {play}");
            send(&mut app, points(3));
            send(&mut app, GameFlow::Pause);
            // Stop: the scene goes back, and the time stands still.
            let hero = app.world_mut().query_filtered::<Entity, With<PlayerPawn>>().single(app.world()).unwrap();
            app.world_mut().despawn(hero);
            app.world_mut().resource_mut::<EditorState>().playing = false;
            app.world_mut().resource_mut::<Time<Virtual>>().pause();
            app.update();
            app.update();
            assert_eq!((state(&app), app.world().resource::<MatchState>().score), (GameState::MainMenu, 0));
            assert!(app.world().resource::<Time<Virtual>>().is_paused());
            app.world_mut().resource_mut::<Time<Virtual>>().unpause();
        }
    }

    #[test]
    fn a_server_with_nobody_in_it_stands_still() {
        let mut app = app(GameMode { time_limit_secs: 1.0, start_in_menu: false, ..default() });
        #[derive(Resource, Default)]
        struct Ran(u32);
        app.init_resource::<Ran>().add_systems(Update, (|mut ran: ResMut<Ran>| ran.0 += 1).in_set(GameplaySystems));
        app.insert_resource(Role::Server);
        for _ in 0..20 {
            app.update();
        }
        let now = |app: &App| (app.world().resource::<MatchState>().elapsed_secs, app.world().resource::<Ran>().0);
        assert_eq!((state(&app), now(&app)), (GameState::Playing, (0.0, 0)), "there is no night to lose while nobody is there");
        let player = app.world_mut().spawn(PlayerState { number: 1, ..default() }).id();
        for _ in 0..5 {
            app.update();
        }
        let (elapsed, ran) = now(&app);
        assert!(elapsed > 0.3 && ran >= 4, "{elapsed} {ran}");
        app.world_mut().despawn(player);
        app.update();
        let stopped = now(&app);
        for _ in 0..20 {
            app.update();
        }
        assert_eq!(now(&app), stopped, "who comes back finds it where it was");
        app.world_mut().resource_mut::<GameMode>().waits_for_players = false;
        for _ in 0..20 {
            app.update();
        }
        assert_eq!(state(&app), GameState::MatchOver);
    }

    #[test]
    fn simulate_has_no_player_until_the_user_possesses_it() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(GameMode { start_in_menu: false, ..default() })
            .insert_resource(EditorState::default())
            .insert_resource(spawner())
            .add_plugins((crate::input::plugin, crate::player::plugin, plugin));
        let at = Transform::from_xyz(1.0, 0.0, 2.0);
        app.world_mut().spawn((PlayerStart { actor: "hero".into(), ..default() }, at, GlobalTransform::from(at)));
        app.update();
        let mut editor = app.world_mut().resource_mut::<EditorState>();
        (editor.playing, editor.ejected, editor.simulating) = (true, true, true);
        for _ in 0..4 {
            app.update();
        }
        assert_eq!((state(&app), made(&mut app).len()), (GameState::Playing, 0), "the level runs by itself");
        let mut editor = app.world_mut().resource_mut::<EditorState>();
        (editor.ejected, editor.simulating) = (false, false);
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(made(&mut app), vec![at.translation], "once");
    }

    /// Play From Here: the actor of the start, at the point that was chosen, each time.
    #[test]
    fn everybody_starts_from_the_point_that_was_chosen() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(GameMode { start_in_menu: false, respawn_delay_secs: 0.0, ..default() })
            .insert_resource(EditorState::default())
            .insert_resource(spawner())
            .add_plugins((crate::input::plugin, crate::player::plugin, plugin));
        let at = Transform::from_xyz(1.0, 0.0, 2.0);
        app.world_mut().spawn((PlayerStart { actor: "hero".into(), ..default() }, at, GlobalTransform::from(at)));
        app.update();
        let chosen = Vec3::new(500.0, -300.0, 40.0);
        app.insert_resource(PlayFrom(Transform::from_translation(chosen)));
        app.world_mut().resource_mut::<EditorState>().playing = true;
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(made(&mut app), vec![chosen]);
        // Another level has starts of its own.
        level_opened(app.world_mut());
        assert!(!app.world().contains_resource::<PlayFrom>());
    }

    #[test]
    fn the_player_of_a_level_that_arrives_late() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).insert_resource(GameMode { start_in_menu: false, ..default() }).insert_resource(spawner()).add_plugins((crate::input::plugin, crate::player::plugin, plugin));
        app.update();
        app.update();
        assert_eq!((state(&app), made(&mut app).len()), (GameState::Playing, 0));
        let at = Transform::from_xyz(4.0, 5.0, 1.0);
        app.world_mut().spawn((PlayerStart { actor: "hero".into(), ..default() }, at, GlobalTransform::from(at)));
        app.update();
        app.update();
        assert_eq!(made(&mut app), [at.translation], "one, and only once");
    }

    #[test]
    fn menu_play_pause_and_time_limit() {
        let mut app = app(GameMode { time_limit_secs: 1.0, on_time_up: MatchResult::Won, ..default() });
        assert_eq!(state(&app), GameState::MainMenu);
        let pawn = app.world_mut().spawn((PlayerPawn, Transform::default())).id();

        send(&mut app, GameFlow::StartMatch);
        assert_eq!(state(&app), GameState::Playing);
        assert_eq!(app.world().get::<Transform>(pawn).unwrap().translation, Vec3::new(1.0, 0.0, 2.0));
        assert_eq!(app.world().resource::<MatchState>().match_index, 1);

        send(&mut app, GameFlow::TogglePause);
        assert_eq!(state(&app), GameState::Paused);
        assert!(app.world().resource::<Time<Virtual>>().is_paused());
        let elapsed = app.world().resource::<MatchState>().elapsed_secs;
        for _ in 0..5 {
            app.update();
        }
        assert_eq!(app.world().resource::<MatchState>().elapsed_secs, elapsed, "time stands still while paused");

        send(&mut app, GameFlow::TogglePause);
        assert_eq!(state(&app), GameState::Playing);
        assert!(!app.world().resource::<Time<Virtual>>().is_paused());
        for _ in 0..15 {
            app.update();
        }
        assert_eq!(state(&app), GameState::MatchOver);
        let matches = app.world().resource::<MatchState>();
        assert_eq!(matches.result, Some(MatchResult::Won));
        assert_eq!(matches.reason, "time up");
    }

    /// The Player Start says which actor the player is; a character already in the level is another one.
    #[test]
    fn the_start_chooses_the_actor() {
        let mut app = app(GameMode { lives: 0, respawn_delay_secs: 0.5, ..default() });
        app.insert_resource(PlayerActorSpawner::new(|commands, actor, at| commands.spawn((Name::new(actor.to_owned()), at)).id()));
        app.insert_resource(PlayerSpawner::new(|_, _| panic!("the start comes first")));
        let mut starts = app.world_mut().query::<&mut PlayerStart>();
        starts.single_mut(app.world_mut()).unwrap().actor = "hero.oxactor".to_owned();
        let heroes = |app: &mut App| -> Vec<(String, Vec3)> {
            app.world_mut().query_filtered::<(&Name, &Transform), With<PlayerPawn>>().iter(app.world()).map(|(name, at)| (name.to_string(), at.translation)).collect()
        };
        let hero = vec![("hero.oxactor".to_owned(), Vec3::new(1.0, 0.0, 2.0))];
        send(&mut app, GameFlow::StartMatch);
        assert_eq!(heroes(&mut app), hero);
        send(&mut app, GameFlow::PlayerDied(None));
        assert_eq!(heroes(&mut app), []);
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(heroes(&mut app), hero, "it comes back");
        send(&mut app, GameFlow::StartMatch);
        assert_eq!(heroes(&mut app), hero, "one per match");
    }

    #[test]
    fn spawner_lives_and_score() {
        let mut app = app(GameMode { lives: 2, respawn_delay_secs: 0.5, score_to_win: 3, ..default() });
        app.insert_resource(PlayerSpawner::new(|commands, at| commands.spawn((Name::new("Hero"), at)).id()));
        send(&mut app, GameFlow::StartMatch);
        let heroes = |app: &mut App| app.world_mut().query_filtered::<&Transform, With<PlayerPawn>>().iter(app.world()).count();
        assert_eq!(heroes(&mut app), 1);

        send(&mut app, GameFlow::PlayerDied(None));
        assert_eq!(heroes(&mut app), 0);
        assert_eq!(lives(&mut app), 1);
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(heroes(&mut app), 1, "respawned after the delay");

        send(&mut app, points(2));
        assert_eq!(state(&app), GameState::Playing);
        send(&mut app, points(1));
        assert_eq!(state(&app), GameState::MatchOver);
        assert_eq!(app.world().resource::<MatchState>().result, Some(MatchResult::Won));

        // Starting again despawns the old character and spawns a new one.
        send(&mut app, GameFlow::StartMatch);
        assert_eq!(heroes(&mut app), 1);
        assert_eq!(lives(&mut app), 2);

        send(&mut app, GameFlow::PlayerDied(None));
        for _ in 0..4 {
            app.update();
        }
        send(&mut app, GameFlow::PlayerDied(None));
        assert_eq!(state(&app), GameState::MatchOver);
        assert_eq!(app.world().resource::<MatchState>().reason, "no lives left");
    }

    fn players(app: &mut App) -> Vec<(u32, Entity, PlayerState)> {
        let mut all: Vec<_> = app.world_mut().query::<(Entity, &PlayerState)>().iter(app.world()).map(|(entity, player)| (player.number, entity, player.clone())).collect();
        all.sort_by_key(|(number, ..)| *number);
        all
    }

    /// Two people: each has a character, points and lives of their own; the match goes on
    /// until nobody has any left.
    #[test]
    fn two_players_have_a_match_each() {
        let mut app = app(GameMode { lives: 2, respawn_delay_secs: 0.3, ..default() });
        app.insert_resource(crate::player::LocalPlayers(2)).insert_resource(spawner());
        app.world_mut().query::<&mut PlayerStart>().single_mut(app.world_mut()).unwrap().actor = "hero".to_owned();
        app.update();
        send(&mut app, GameFlow::StartMatch);
        let both = players(&mut app);
        assert_eq!(both.iter().map(|(number, _, player)| (*number, player.lives_left)).collect::<Vec<_>>(), [(1, 2), (2, 2)]);
        let pawn = |app: &App, player: Entity| app.world().get::<Controls>(player).and_then(Controls::pawn);
        let at = |app: &App, pawn: Entity| app.world().get::<Transform>(pawn).unwrap().translation;
        let (first, second) = (both[0].1, both[1].1);
        let (his, hers) = (pawn(&app, first).unwrap(), pawn(&app, second).unwrap());
        assert_eq!(at(&app, his), Vec3::new(1.0, 0.0, 2.0));
        assert!((at(&app, hers).distance(at(&app, his)) - SIDE_BY_SIDE).abs() < 1e-3, "one next to the other");

        send(&mut app, GameFlow::AddScore { points: 5, player: Some(hers) });
        send(&mut app, GameFlow::AddScore { points: 1, player: Some(first) });
        assert_eq!(app.world().resource::<MatchState>().score, 6);
        assert_eq!(players(&mut app).iter().map(|(.., player)| player.score).collect::<Vec<_>>(), [1, 5]);

        // She falls: he goes on as if nothing had happened, and she comes back.
        send(&mut app, GameFlow::PlayerDied(Some(hers)));
        assert_eq!((pawn(&app, first), pawn(&app, second)), (Some(his), None));
        for _ in 0..5 {
            app.update();
        }
        let again = pawn(&app, second).unwrap();
        assert_ne!(again, hers);
        assert_eq!(players(&mut app).iter().map(|(.., player)| player.lives_left).collect::<Vec<_>>(), [2, 1]);
        // Out of lives she watches; the match is lost when he is out too.
        send(&mut app, GameFlow::PlayerDied(Some(second)));
        for _ in 0..5 {
            app.update();
        }
        assert_eq!((state(&app), pawn(&app, second)), (GameState::Playing, None));
        for _ in 0..2 {
            send(&mut app, GameFlow::PlayerDied(Some(first)));
            for _ in 0..5 {
                app.update();
            }
        }
        assert_eq!(state(&app), GameState::MatchOver);
    }

    /// In a level with a character and no Player Start, who comes after the first gets one
    /// like it, next to where it was put; and a new match brings it back there.
    #[test]
    fn the_character_of_the_level_is_enough_for_everybody() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(GameMode { start_in_menu: false, lives: 0, respawn_delay_secs: 0.0, ..default() })
            .insert_resource(spawner().like(|commands, like, at| commands.spawn((Name::new(format!("like {like}")), at)).id()))
            .insert_resource(crate::player::LocalPlayers(2))
            .add_plugins((crate::input::plugin, crate::player::plugin, plugin));
        let place = Vec3::new(4.0, 5.0, 1.0);
        let level = app.world_mut().spawn((PlayerPawn, Transform::from_translation(place))).id();
        for _ in 0..3 {
            app.update();
        }
        let both = players(&mut app);
        let pawn = |app: &App, index: usize| app.world().get::<Controls>(both[index].1).and_then(Controls::pawn);
        assert_eq!(pawn(&app, 0), Some(level));
        let other = pawn(&app, 1).unwrap();
        assert!((app.world().get::<Transform>(other).unwrap().translation.distance(place) - SIDE_BY_SIDE).abs() < 1e-3);
        app.world_mut().get_mut::<Transform>(level).unwrap().translation = Vec3::ZERO;
        send(&mut app, GameFlow::PlayerDied(None));
        assert_eq!(app.world().get::<Transform>(level).unwrap().translation, place);
    }

    /// Who comes in the middle gets a character, and takes it along when they leave.
    #[test]
    fn somebody_joins_and_leaves() {
        let mut app = app(GameMode { lives: 3, ..default() });
        app.insert_resource(spawner());
        app.world_mut().query::<&mut PlayerStart>().single_mut(app.world_mut()).unwrap().actor = "hero".to_owned();
        send(&mut app, GameFlow::StartMatch);
        assert_eq!(made(&mut app).len(), 1);
        app.world_mut().resource_mut::<crate::player::LocalPlayers>().0 = 2;
        app.update();
        app.update();
        assert_eq!(made(&mut app).len(), 2);
        assert_eq!(players(&mut app)[1].2.lives_left, 3);
        app.world_mut().resource_mut::<crate::player::LocalPlayers>().0 = 1;
        app.update();
        app.update();
        assert_eq!((made(&mut app).len(), players(&mut app).len()), (1, 1));
    }

    /// With others the pause is a menu: time goes on, and starts again if it stood still.
    #[test]
    fn a_pause_does_not_stop_the_others() {
        let mut app = app(GameMode::default());
        app.world_mut().spawn((PlayerPawn, Transform::default()));
        #[derive(Resource, Default)]
        struct Ran(u32);
        app.init_resource::<Ran>().add_systems(FixedUpdate, (|mut ran: ResMut<Ran>| ran.0 += 1).in_set(GameplaySystems));
        send(&mut app, GameFlow::StartMatch);
        send(&mut app, GameFlow::Pause);
        assert!(app.world().resource::<Time<Virtual>>().is_paused());
        app.world_mut().resource_mut::<crate::player::LocalPlayers>().0 = 2;
        app.update();
        app.update();
        assert!(!app.world().resource::<Time<Virtual>>().is_paused());
        let before = app.world().resource::<Ran>().0;
        app.update();
        app.update();
        assert_eq!(state(&app), GameState::Paused);
        assert!(app.world().resource::<Ran>().0 > before, "the rules run on");
        // For everybody, if the game says so.
        send(&mut app, GameFlow::Resume);
        app.world_mut().resource_mut::<GameMode>().pause = PauseRule::Always;
        send(&mut app, GameFlow::Pause);
        assert!(app.world().resource::<Time<Virtual>>().is_paused());
    }

    /// In somebody else's match the rules are over there.
    #[test]
    fn a_client_does_not_decide() {
        let mut app = app(GameMode::default());
        app.insert_resource(Role::Client);
        #[derive(Resource, Default)]
        struct Ran(u32, u32);
        app.init_resource::<Ran>()
            .add_systems(FixedUpdate, (|mut ran: ResMut<Ran>| ran.0 += 1).in_set(GameplaySystems))
            .add_systems(Update, (|mut ran: ResMut<Ran>| ran.1 += 1).in_set(GameplaySystems));
        send(&mut app, GameFlow::StartMatch);
        assert_eq!(state(&app), GameState::MainMenu);
        // As it arrives from the server.
        app.world_mut().resource_mut::<NextState<GameState>>().set(GameState::Playing);
        for _ in 0..4 {
            app.update();
        }
        let ran = app.world().resource::<Ran>();
        assert_eq!((ran.0, ran.1 > 0), (0, true));
    }

    #[test]
    fn systems_have_no_access_conflicts() {
        fn initializes<M>(system: impl IntoSystem<(), (), M>) {
            IntoSystem::into_system(system).initialize(&mut World::new());
        }
        initializes(handle_flow);
        initializes(respawn_players);
        initializes(make_late_players);
        initializes(others_do_not_wait);
        initializes(pause_time);
        initializes(follow_play);
    }
}
