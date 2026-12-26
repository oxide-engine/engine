//! Game states and match rules (game mode).
//!
//! - [`GameState`] is a Bevy `States`: main menu, in game, paused,
//!   match over. `InMatch` (computed) is true for all states
//!   inside a match, pause included.
//! - [`GameMode`] is the rules declared as data: time limit,
//!   score to win, lives, wait before respawning.
//! - [`MatchState`] is the state of the match in progress: time, points, lives,
//!   outcome.
//! - The player spawns on a [`PlayerStart`]: either the game's
//!   [`PlayerSpawner`] creates it, or (without a spawner) the [`PlayerPawn`] entities
//!   already in the level are moved there.
//! - In the editor a match belongs to one Play: it begins there (at the menu, or
//!   playing with `start_in_menu: false`), and Stop ends it.
//! - The game drives the flow with the [`GameFlow`] message and listens to the
//!   [`MatchStarted`] and [`MatchEnded`] events (observers).
//!
//! Gameplay systems go in [`GameplaySystems`]: they run only in
//! [`GameState::Playing`], both in `Update` and in `FixedUpdate`.

use crate::character::game_running;
use bevy::prelude::*;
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
    /// Player lives: at zero the match is lost (0 = infinite).
    pub lives: u32,
    /// Wait before respawning after a death.
    pub respawn_delay_secs: f32,
    /// Starts from the main menu (false: enters the match right away).
    pub start_in_menu: bool,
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
    pub score: i64,
    pub lives_left: u32,
    /// Countdown to respawn (`None` if the player is alive).
    pub respawn_in: Option<f32>,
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

/// Where the player spawns. With several points the one with the lowest `order` is used.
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

/// How the actor of a [`PlayerStart`] is made: the runtime, which knows the actors, gives it.
#[derive(Resource)]
pub struct PlayerActorSpawner(pub Box<SpawnActorFn>);

impl PlayerActorSpawner {
    pub fn new(spawn: impl Fn(&mut Commands, &str, Transform) -> Entity + Send + Sync + 'static) -> Self {
        Self(Box::new(spawn))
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
    /// The player died: loses a life, respawns or loses the match.
    PlayerDied,
    /// Adds points (also negative).
    AddScore(i64),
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

/// The gameplay systems: they run only in [`GameState::Playing`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct GameplaySystems;

/// Flow handling, in `Update` before [`GameplaySystems`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct GameFlowSystems;

/// Remembers whether we set the virtual time pause ourselves: the editor
/// uses the same time for its pause and must not be disturbed.
#[derive(Resource, Default)]
struct PausedByFlow(bool);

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
        .configure_sets(Update, GameFlowSystems.before(GameplaySystems))
        .configure_sets(Update, GameplaySystems.run_if(in_state(GameState::Playing)))
        .configure_sets(FixedUpdate, GameplaySystems.run_if(in_state(GameState::Playing)))
        .add_systems(
            Update,
            (follow_play, sync_restored_state.run_if(game_running), handle_flow, tick_match, respawn_player, make_late_player, mirror_state).chain().in_set(GameFlowSystems),
        )
        .add_systems(OnEnter(GameState::Paused), pause_time)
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

#[allow(clippy::too_many_arguments)]
fn handle_flow(
    mut commands: Commands,
    mut messages: MessageReader<GameFlow>,
    mode: Res<GameMode>,
    mut matches: ResMut<MatchState>,
    state: Res<State<GameState>>,
    mut next: ResMut<NextState<GameState>>,
    scoped: Query<(Entity, Has<PlayerPawn>), With<MatchScoped>>,
    (spawner, actors): (Option<Res<PlayerSpawner>>, Option<Res<PlayerActorSpawner>>),
    starts: Query<(&PlayerStart, &GlobalTransform)>,
    mut pawn_transforms: Pawns,
    (mut due, editor): (ResMut<PlayerDue>, Option<Res<EditorState>>),
) {
    // The state "after" this frame's commands, for commands in a row.
    let mut current = *state.get();
    for message in messages.read() {
        match message {
            GameFlow::StartMatch => {
                for (entity, _) in &scoped {
                    commands.entity(entity).despawn();
                }
                let index = matches.match_index + 1;
                *matches = MatchState { match_index: index, lives_left: mode.lives, ..default() };
                *due = if simulating(&editor) {
                    PlayerDue::WhenPossessed
                } else {
                    place_player(&mut commands, spawner.as_deref(), actors.as_deref(), &starts, &mut pawn_transforms);
                    if starts.is_empty() && spawner.is_none() { PlayerDue::WithTheLevel } else { PlayerDue::No }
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
                current = GameState::MainMenu;
                next.set(current);
            }
            GameFlow::End { result, reason } if matches!(current, GameState::Playing | GameState::Paused) => {
                end_match(&mut commands, &mut matches, &mut next, *result, reason.clone());
                current = GameState::MatchOver;
            }
            GameFlow::PlayerDied if current == GameState::Playing && matches.respawn_in.is_none() => {
                if mode.lives > 0 {
                    matches.lives_left = matches.lives_left.saturating_sub(1);
                }
                if mode.lives > 0 && matches.lives_left == 0 {
                    end_match(&mut commands, &mut matches, &mut next, MatchResult::Lost, "no lives left".into());
                    current = GameState::MatchOver;
                } else {
                    // One made for the match goes; one of the level stays (it is only moved).
                    for (pawn, _) in scoped.iter().filter(|(_, is_pawn)| *is_pawn) {
                        commands.entity(pawn).despawn();
                    }
                    matches.respawn_in = Some(mode.respawn_delay_secs);
                }
            }
            GameFlow::AddScore(points) if current == GameState::Playing => {
                matches.score += points;
                if mode.score_to_win > 0 && matches.score >= mode.score_to_win {
                    end_match(&mut commands, &mut matches, &mut next, MatchResult::Won, "score reached".into());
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
    next: &mut NextState<GameState>,
    result: MatchResult,
    reason: String,
) {
    info!("flow: match over, {result:?} ({reason})");
    matches.result = Some(result);
    matches.reason = reason.clone();
    matches.respawn_in = None;
    next.set(GameState::MatchOver);
    commands.trigger(MatchEnded { result, reason });
}

/// The players, and whether the match made them (or they are in the level).
type Pawns<'w, 's> = Query<'w, 's, (&'static mut Transform, Has<MatchScoped>), With<PlayerPawn>>;

/// Creates the player from the actor of the start or with the spawner, or moves the [`PlayerPawn`]s back to the
/// starting point.
fn place_player(
    commands: &mut Commands,
    spawner: Option<&PlayerSpawner>,
    actors: Option<&PlayerActorSpawner>,
    starts: &Query<(&PlayerStart, &GlobalTransform)>,
    pawns: &mut Pawns,
) {
    let start = starts.iter().min_by_key(|(start, _)| start.order);
    let actor = start.map_or("", |(start, _)| &start.actor);
    let start = start.map(|(_, global)| global.compute_transform());
    if let (false, Some(actors)) = (actor.is_empty(), actors) {
        if pawns.iter().any(|(_, scoped)| !scoped) {
            warn!("the level has a player of its own and its Player Start makes another one: both move with the same keys. Delete the first, or clear the actor of the Player Start");
        }
        // The size is the actor's.
        let entity = (actors.0)(commands, actor, start.unwrap_or_default().with_scale(Vec3::ONE));
        commands.entity(entity).insert((PlayerPawn, MatchScoped));
        return;
    }
    match spawner {
        Some(spawner) => {
            let entity = (spawner.0)(commands, start.unwrap_or_default());
            commands.entity(entity).insert((PlayerPawn, MatchScoped));
        }
        // In a level without a `PlayerStart` the player starts where it was put.
        None => {
            let Some(start) = start else { return };
            for (mut transform, _) in pawns.iter_mut() {
                transform.translation = start.translation;
                transform.rotation = start.rotation;
            }
        }
    }
}

fn tick_match(
    time: Res<Time>,
    state: Res<State<GameState>>,
    mode: Res<GameMode>,
    mut matches: ResMut<MatchState>,
    mut flow: MessageWriter<GameFlow>,
) {
    if *state.get() != GameState::Playing {
        return;
    }
    matches.elapsed_secs += time.delta_secs();
    if mode.time_limit_secs > 0.0 && matches.elapsed_secs >= mode.time_limit_secs && matches.result.is_none() {
        flow.write(GameFlow::End { result: mode.on_time_up, reason: "time up".into() });
    }
}

fn respawn_player(
    mut commands: Commands,
    time: Res<Time>,
    state: Res<State<GameState>>,
    mut matches: ResMut<MatchState>,
    (spawner, actors): (Option<Res<PlayerSpawner>>, Option<Res<PlayerActorSpawner>>),
    starts: Query<(&PlayerStart, &GlobalTransform)>,
    mut pawns: Pawns,
) {
    if *state.get() != GameState::Playing {
        return;
    }
    let Some(left) = matches.respawn_in else {
        return;
    };
    let left = left - time.delta_secs();
    if left > 0.0 {
        matches.respawn_in = Some(left);
        return;
    }
    matches.respawn_in = None;
    place_player(&mut commands, spawner.as_deref(), actors.as_deref(), &starts, &mut pawns);
}

/// The player that was not made at the beginning of the match: the user possesses it
/// after Simulate, or the level arrived later. In the second case only the one that an
/// actor makes: one that is in the level is already where it was put.
fn make_late_player(
    mut commands: Commands,
    mut due: ResMut<PlayerDue>,
    editor: Option<Res<EditorState>>,
    (spawner, actors): (Option<Res<PlayerSpawner>>, Option<Res<PlayerActorSpawner>>),
    starts: Query<(&PlayerStart, &GlobalTransform)>,
    mut pawns: Pawns,
) {
    if *due == PlayerDue::WhenPossessed {
        if !simulating(&editor) {
            *due = PlayerDue::No;
            place_player(&mut commands, spawner.as_deref(), actors.as_deref(), &starts, &mut pawns);
        }
        return;
    }
    if *due == PlayerDue::No || starts.is_empty() {
        return;
    }
    *due = PlayerDue::No;
    let by_actor = starts.iter().min_by_key(|(start, _)| start.order).is_some_and(|(start, _)| !start.actor.is_empty());
    if by_actor && !pawns.iter_mut().any(|(_, scoped)| scoped) {
        place_player(&mut commands, None, actors.as_deref(), &starts, &mut pawns);
    }
}

fn mirror_state(state: Res<State<GameState>>, next: Res<NextState<GameState>>, mut matches: ResMut<MatchState>) {
    let current = match next.as_ref() {
        NextState::Pending(pending) | NextState::PendingIfDifferent(pending) => *pending,
        NextState::Unchanged => *state.get(),
    };
    if matches.state != current {
        matches.state = current;
    }
}

fn pause_time(mut time: ResMut<Time<Virtual>>, mut ours: ResMut<PausedByFlow>) {
    ours.0 = !time.is_paused();
    if ours.0 {
        time.pause();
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
            .add_plugins(plugin);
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
            .add_plugins(plugin);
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
            send(&mut app, GameFlow::AddScore(3));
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
    fn simulate_has_no_player_until_the_user_possesses_it() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(GameMode { start_in_menu: false, ..default() })
            .insert_resource(EditorState::default())
            .insert_resource(spawner())
            .add_plugins(plugin);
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

    #[test]
    fn the_player_of_a_level_that_arrives_late() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).insert_resource(GameMode { start_in_menu: false, ..default() }).insert_resource(spawner()).add_plugins(plugin);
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
        send(&mut app, GameFlow::PlayerDied);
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

        send(&mut app, GameFlow::PlayerDied);
        assert_eq!(heroes(&mut app), 0);
        assert_eq!(app.world().resource::<MatchState>().lives_left, 1);
        for _ in 0..4 {
            app.update();
        }
        assert_eq!(heroes(&mut app), 1, "respawned after the delay");

        send(&mut app, GameFlow::AddScore(2));
        assert_eq!(state(&app), GameState::Playing);
        send(&mut app, GameFlow::AddScore(1));
        assert_eq!(state(&app), GameState::MatchOver);
        assert_eq!(app.world().resource::<MatchState>().result, Some(MatchResult::Won));

        // Starting again despawns the old character and spawns a new one.
        send(&mut app, GameFlow::StartMatch);
        assert_eq!(heroes(&mut app), 1);
        assert_eq!(app.world().resource::<MatchState>().lives_left, 2);

        send(&mut app, GameFlow::PlayerDied);
        for _ in 0..4 {
            app.update();
        }
        send(&mut app, GameFlow::PlayerDied);
        assert_eq!(state(&app), GameState::MatchOver);
        assert_eq!(app.world().resource::<MatchState>().reason, "no lives left");
    }
}
