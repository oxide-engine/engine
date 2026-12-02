//! Stati di gioco e regole della partita (game mode).
//!
//! - [`GameState`] è uno `States` di Bevy: menu principale, in gioco, in
//!   pausa, partita finita. `InMatch` (calcolato) vale per tutti gli stati
//!   dentro una partita, pausa compresa.
//! - [`GameMode`] sono le regole dichiarate come dati: limite di tempo,
//!   punteggio per vincere, vite, attesa prima di rinascere.
//! - [`MatchState`] è lo stato della partita in corso: tempo, punti, vite,
//!   esito.
//! - Il giocatore nasce su un [`PlayerStart`]: o lo crea il
//!   [`PlayerSpawner`] del gioco, o (senza spawner) le entità [`PlayerPawn`]
//!   già nel livello vengono riportate lì.
//! - Il gioco comanda il flusso con il messaggio [`GameFlow`] e ascolta gli
//!   eventi [`MatchStarted`] e [`MatchEnded`] (observer).
//!
//! I sistemi di gameplay vanno in [`GameplaySystems`]: girano solo in
//! [`GameState::Playing`], sia in `Update` sia in `FixedUpdate`.

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// In che punto del flusso si trova il gioco.
#[derive(States, Reflect, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[reflect(Default)]
pub enum GameState {
    /// Menu principale: nessuna partita.
    #[default]
    MainMenu,
    /// Partita in corso.
    Playing,
    /// Partita ferma: il tempo virtuale è fermo.
    Paused,
    /// Partita finita (vinta o persa), in attesa di ricominciare.
    MatchOver,
}

/// Vale dentro una partita: in gioco, in pausa o a partita finita.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InMatch;

impl ComputedStates for InMatch {
    type SourceStates = GameState;

    fn compute(state: GameState) -> Option<Self> {
        (state != GameState::MainMenu).then_some(InMatch)
    }
}

/// Esito di una partita.
#[derive(Reflect, Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MatchResult {
    Won,
    #[default]
    Lost,
}

/// Le regole della partita.
#[derive(Resource, Reflect, Clone, Debug, PartialEq)]
#[reflect(Resource, Default)]
pub struct GameMode {
    pub name: String,
    /// Durata massima in secondi (0 = nessun limite).
    pub time_limit_secs: f32,
    /// Esito allo scadere del tempo.
    pub on_time_up: MatchResult,
    /// Punti per vincere (0 = la vittoria la decide il gioco).
    pub score_to_win: i64,
    /// Vite del giocatore: a zero la partita è persa (0 = infinite).
    pub lives: u32,
    /// Attesa prima di rinascere dopo una morte.
    pub respawn_delay_secs: f32,
    /// Parte dal menu principale (falso: entra subito in partita).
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

/// Lo stato della partita in corso.
#[derive(Resource, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct MatchState {
    /// Quante partite sono iniziate (cambia a ogni nuova partita).
    pub match_index: u32,
    /// Secondi di gioco (tempo virtuale, la pausa non conta).
    pub elapsed_secs: f32,
    pub score: i64,
    pub lives_left: u32,
    /// Conto alla rovescia per rinascere (`None` se il giocatore è vivo).
    pub respawn_in: Option<f32>,
    pub result: Option<MatchResult>,
    /// Perché è finita ("time up", "all coins", ...).
    pub reason: String,
    /// Lo stato di gioco, copiato qui perché si salvi e sopravviva
    /// all'hot-restart insieme al resto.
    pub state: GameState,
}

impl MatchState {
    /// Secondi rimasti, se c'è un limite.
    pub fn time_left(&self, mode: &GameMode) -> Option<f32> {
        (mode.time_limit_secs > 0.0).then(|| (mode.time_limit_secs - self.elapsed_secs).max(0.0))
    }
}

/// Dove nasce il giocatore. Con più punti si usa quello con `order` più basso.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
#[require(Transform)]
pub struct PlayerStart {
    pub order: i32,
}

/// Il personaggio del giocatore. Se il gioco non registra un
/// [`PlayerSpawner`], le entità con questo componente vengono riportate al
/// [`PlayerStart`] a ogni nuova partita e dopo ogni morte.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct PlayerPawn;

/// Entità che appartengono a una partita: si distruggono quando la partita
/// ricomincia o si torna al menu.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
pub struct MatchScoped;

type SpawnFn = dyn Fn(&mut Commands, Transform) -> Entity + Send + Sync;

/// Crea il personaggio del giocatore nella posizione data. L'entità riceve
/// anche [`PlayerPawn`] e [`MatchScoped`].
#[derive(Resource)]
pub struct PlayerSpawner(pub Box<SpawnFn>);

impl PlayerSpawner {
    pub fn new(spawn: impl Fn(&mut Commands, Transform) -> Entity + Send + Sync + 'static) -> Self {
        Self(Box::new(spawn))
    }
}

/// Comandi del flusso di gioco.
#[derive(Message, Clone, Debug, PartialEq)]
pub enum GameFlow {
    /// Nuova partita (dal menu, o ricomincia quella in corso).
    StartMatch,
    Pause,
    Resume,
    TogglePause,
    /// Torna al menu principale e chiude la partita.
    ToMenu,
    /// Fine della partita decisa dal gioco.
    End { result: MatchResult, reason: String },
    /// Il giocatore è morto: perde una vita, rinasce o perde la partita.
    PlayerDied,
    /// Aggiunge punti (anche negativi).
    AddScore(i64),
}

/// Una partita è iniziata (observer): il gioco rimette a posto il suo stato.
#[derive(Event, Clone, Debug)]
pub struct MatchStarted {
    pub match_index: u32,
}

/// La partita è finita (observer).
#[derive(Event, Clone, Debug)]
pub struct MatchEnded {
    pub result: MatchResult,
    pub reason: String,
}

/// I sistemi di gameplay: girano solo in [`GameState::Playing`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct GameplaySystems;

/// Gestione del flusso, in `Update` prima di [`GameplaySystems`].
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct GameFlowSystems;

/// Ricorda se la pausa del tempo virtuale l'abbiamo messa noi: l'editor
/// usa lo stesso tempo per la sua pausa e non va disturbato.
#[derive(Resource, Default)]
struct PausedByFlow(bool);

pub(crate) fn plugin(app: &mut App) {
    if !app.is_plugin_added::<bevy::state::app::StatesPlugin>() {
        app.add_plugins(bevy::state::app::StatesPlugin);
    }
    app.init_state::<GameState>()
        .add_computed_state::<InMatch>()
        .init_resource::<GameMode>()
        .init_resource::<MatchState>()
        .init_resource::<PausedByFlow>()
        .add_message::<GameFlow>()
        .configure_sets(Update, GameFlowSystems.before(GameplaySystems))
        .configure_sets(Update, GameplaySystems.run_if(in_state(GameState::Playing)))
        .configure_sets(FixedUpdate, GameplaySystems.run_if(in_state(GameState::Playing)))
        .add_systems(PostStartup, start_without_menu)
        .add_systems(
            Update,
            (sync_restored_state, handle_flow, tick_match, respawn_player, mirror_state).chain().in_set(GameFlowSystems),
        )
        .add_systems(OnEnter(GameState::Paused), pause_time)
        .add_systems(OnExit(GameState::Paused), resume_time);
}

fn start_without_menu(mode: Res<GameMode>, mut flow: MessageWriter<GameFlow>) {
    if !mode.start_in_menu {
        flow.write(GameFlow::StartMatch);
    }
}

/// Dopo un hot-restart o un caricamento `MatchState.state` può dire uno stato
/// diverso da quello vero: vince quello salvato.
fn sync_restored_state(
    matches: Res<MatchState>,
    state: Res<State<GameState>>,
    mut next: ResMut<NextState<GameState>>,
    mut last_seen: Local<Option<GameState>>,
) {
    if matches.is_changed() && *last_seen != Some(matches.state) && matches.state != *state.get() {
        info!("flow: stato ripristinato {:?}", matches.state);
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
    scoped: Query<Entity, With<MatchScoped>>,
    pawns: Query<Entity, With<PlayerPawn>>,
    spawner: Option<Res<PlayerSpawner>>,
    starts: Query<(&PlayerStart, &GlobalTransform)>,
    mut pawn_transforms: Query<&mut Transform, With<PlayerPawn>>,
) {
    // Lo stato "dopo" i comandi di questo frame, per comandi in fila.
    let mut current = *state.get();
    for message in messages.read() {
        match message {
            GameFlow::StartMatch => {
                for entity in &scoped {
                    commands.entity(entity).despawn();
                }
                let index = matches.match_index + 1;
                *matches = MatchState { match_index: index, lives_left: mode.lives, ..default() };
                place_player(&mut commands, spawner.as_deref(), &starts, &mut pawn_transforms);
                current = GameState::Playing;
                next.set(current);
                info!("flow: partita {index} ({})", mode.name);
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
                for entity in &scoped {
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
                    // Senza spawner il personaggio resta (viene solo spostato).
                    if spawner.is_some() {
                        for pawn in &pawns {
                            commands.entity(pawn).despawn();
                        }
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
    info!("flow: partita finita, {result:?} ({reason})");
    matches.result = Some(result);
    matches.reason = reason.clone();
    matches.respawn_in = None;
    next.set(GameState::MatchOver);
    commands.trigger(MatchEnded { result, reason });
}

/// Crea il giocatore con lo spawner, o riporta i [`PlayerPawn`] al punto di
/// partenza.
fn place_player(
    commands: &mut Commands,
    spawner: Option<&PlayerSpawner>,
    starts: &Query<(&PlayerStart, &GlobalTransform)>,
    pawns: &mut Query<&mut Transform, With<PlayerPawn>>,
) {
    let start = starts
        .iter()
        .min_by_key(|(start, _)| start.order)
        .map(|(_, global)| global.compute_transform())
        .unwrap_or_default();
    match spawner {
        Some(spawner) => {
            let entity = (spawner.0)(commands, start);
            commands.entity(entity).insert((PlayerPawn, MatchScoped));
        }
        None => {
            for mut transform in pawns.iter_mut() {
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
    spawner: Option<Res<PlayerSpawner>>,
    starts: Query<(&PlayerStart, &GlobalTransform)>,
    mut pawns: Query<&mut Transform, With<PlayerPawn>>,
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
    place_player(&mut commands, spawner.as_deref(), &starts, &mut pawns);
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
        assert_eq!(app.world().resource::<MatchState>().elapsed_secs, elapsed, "in pausa il tempo è fermo");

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
        assert_eq!(heroes(&mut app), 1, "rinato dopo l'attesa");

        send(&mut app, GameFlow::AddScore(2));
        assert_eq!(state(&app), GameState::Playing);
        send(&mut app, GameFlow::AddScore(1));
        assert_eq!(state(&app), GameState::MatchOver);
        assert_eq!(app.world().resource::<MatchState>().result, Some(MatchResult::Won));

        // Ricominciare distrugge il personaggio vecchio e ne crea uno nuovo.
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
