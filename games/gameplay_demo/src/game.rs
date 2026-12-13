//! Regole del gioco: movimento, raccolta, guardie, sconfitta e nuova partita.
//! Non dipende da input, rendering o UI, quindi gira anche nei test con
//! `MinimalPlugins` (più fisica e gameplay framework).
//!
//! Il flusso (menu, partita, pausa, fine) è quello di `oxide_gameplay`
//! ([`GameState`], [`MatchState`]); qui ci sono solo le regole di questo
//! gioco, che girano in [`GameplaySystems`] (cioè solo in partita):
//!
//! - il personaggio usa il character controller di `oxide_physics`;
//! - raccogliere tutte le monete fa vincere ([`GameFlow::End`]);
//! - farsi prendere costa una vita ([`GameFlow::PlayerDied`]); dopo un attimo
//!   si rinasce sul [`PlayerStart`], invulnerabili per qualche secondo;
//! - le guardie rosse sono guidate dallo script Tarsia `Content/ai/guard.ox`
//!   e si muovono con regole semplici; il cacciatore viola usa navmesh e
//!   Tarsia (`Content/ai/hunter.ox`).
//!
//! Tutto lo stato sta in componenti e risorse `Reflect`: compare
//! nell'inspector, finisce nei salvataggi e sopravvive all'hot-restart.
//! Per lo stesso motivo le monete raccolte non vengono distrutte ma nascoste.

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::physics::{CharacterController, CharacterInput, CharacterState, Collider, Velocity};
use oxide_runtime::axes::{FORWARD, RIGHT, facing, ground, over_ground};
use oxide_runtime::tarsia_lang::bevy_runtime::{TarsiaPlugin, TarsiaRuntime, TarsiaScript};
use oxide_runtime::tarsia_lang::vm::Value;

/// Metà del lato dell'arena quadrata, in metri.
pub const ARENA_HALF: f32 = 10.0;

/// Sorgente Tarsia della macchina a stati delle guardie.
pub const GUARD_OX: &str = include_str!("../Content/ai/guard.ox");
pub const GUARD_SCRIPT_PATH: &str = "ai/guard.ox";

/// Componente `TarsiaScript` configurato per la guardia.
pub fn guard_script() -> TarsiaScript {
    TarsiaScript {
        script: GUARD_SCRIPT_PATH.into(),
        component: "Guard".into(),
        ..default()
    }
}

/// Il personaggio controllato dal giocatore.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Player {
    /// Metri al secondo.
    pub speed: f32,
    pub radius: f32,
    /// Velocità verticale del salto.
    pub jump_speed: f32,
    /// Secondi di invulnerabilità rimasti (dopo essere rinati).
    pub invulnerable_secs: f32,
}

impl Default for Player {
    fn default() -> Self {
        Self { speed: 6.0, radius: 0.5, jump_speed: 6.5, invulnerable_secs: 0.0 }
    }
}

/// Dove nasce il giocatore.
pub const PLAYER_SPAWN: Vec3 = Vec3::new(0.0, 0.0, 0.5);

/// Una moneta da raccogliere.
#[derive(Component, Reflect, Debug, Clone, Default)]
#[reflect(Component, Default)]
pub struct Coin {
    pub collected: bool,
}

/// Una guardia: pattuglia avanti e indietro e insegue il giocatore quando lo
/// vede. Lo stato (pattuglia, inseguimento, ritorno) lo decide la macchina a
/// stati `guard`; qui ci sono i parametri del movimento. Ha salute
/// ([`crate::combat::Health`]): saltandoci sopra la si stordisce.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
#[require(crate::combat::Health)]
pub struct Enemy {
    pub patrol_speed: f32,
    pub chase_speed: f32,
    /// Distanza entro cui vede il giocatore.
    pub sight: f32,
    pub radius: f32,
    /// Centro della pattuglia e punto di partenza.
    pub home: Vec3,
    /// Direction of the patrol (on the ground).
    pub patrol_axis: Vec3,
    /// Metà della lunghezza della pattuglia.
    pub patrol_extent: f32,
    /// Posizione lungo la pattuglia, in secondi di cammino.
    pub patrol_time: f32,
}

impl Default for Enemy {
    fn default() -> Self {
        Self {
            patrol_speed: 2.5,
            chase_speed: 3.6,
            sight: 3.5,
            radius: 0.55,
            home: Vec3::ZERO,
            patrol_axis: RIGHT,
            patrol_extent: 4.0,
            patrol_time: 0.0,
        }
    }
}

/// Un ostacolo fisso a forma di scatola, che blocca le guardie (il giocatore
/// lo blocca il suo collider).
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Obstacle {
    /// Half of the size on the ground (X and Y).
    pub half_extents: Vec2,
}

impl Default for Obstacle {
    fn default() -> Self {
        Self { half_extents: Vec2::splat(0.5) }
    }
}

/// Un oggetto dinamico che il giocatore può spingere; a ogni nuova partita
/// torna al suo posto.
#[derive(Component, Reflect, Debug, Clone, Default)]
#[reflect(Component, Default)]
pub struct Pushable {
    pub home: Vec3,
}

/// Fa ruotare un'entità su se stessa (monete).
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Spinner {
    /// Radianti al secondo.
    pub speed: f32,
}

impl Default for Spinner {
    fn default() -> Self {
        Self { speed: 2.0 }
    }
}

/// Monete della partita in corso.
#[derive(Resource, Reflect, Debug, Clone, Default, PartialEq, Eq)]
#[reflect(Resource, Default)]
pub struct Score {
    pub collected: u32,
    pub total: u32,
}

/// Cosa vuole fare il giocatore in questo frame. La scrive `input.rs` (o un
/// test), la consumano le regole.
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq)]
pub struct PlayerIntent {
    /// Direction as on a stick: x to the right (+Y of the world), y forward
    /// (+X). Length ≤ 1.
    pub movement: Vec2,
    pub jump: bool,
    /// Usa l'oggetto vicino (il santuario).
    pub interact: bool,
}

/// Il personaggio: regole, controller cinematico, capsula, punto di
/// rinascita del flusso di gioco e salvataggio.
pub fn player_bundle(player: Player) -> impl Bundle {
    let radius = player.radius - 0.1;
    (
        Name::new("Player"),
        Transform::from_translation(PLAYER_SPAWN),
        CharacterController::default(),
        Collider::Capsule { radius, height: 1.0 },
        PlayerPawn,
        Saveable::default(),
        player,
    )
}

/// Ordine dei sistemi nel frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum GameSet {
    /// Lettura dell'input → [`PlayerIntent`].
    Input,
    /// Regole del gioco.
    Simulate,
    /// Camera, UI e altro che mostra lo stato.
    Present,
}

/// Regole del gioco, senza input né grafica. Richiede `OxideGameplayPlugin`.
pub struct GameRulesPlugin;

impl Plugin for GameRulesPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<TarsiaPlugin>() {
            app.add_plugins(TarsiaPlugin);
        }
        app.init_resource::<Score>()
            .init_resource::<PlayerIntent>()
            .insert_resource(GameMode {
                name: "Coin Rush".into(),
                time_limit_secs: 150.0,
                on_time_up: MatchResult::Lost,
                score_to_win: 0, // vince chi raccoglie tutte le monete (`collect_coins`)
                lives: 3,
                respawn_delay_secs: 1.0,
                start_in_menu: true,
            })
            .add_systems(Startup, load_guard_script)
            .configure_sets(Update, (GameSet::Input, GameSet::Simulate, GameSet::Present).chain())
            .configure_sets(Update, GameplaySystems.in_set(GameSet::Simulate))
            .add_systems(
                Update,
                (grant_invulnerability, move_player, sense_for_guards, move_enemies, collect_coins, check_defeat)
                    .chain()
                    .in_set(GameplaySystems),
            )
            .add_systems(OnExit(GameState::Playing), stop_player)
            .add_systems(Update, (count_coins, spin).in_set(GameSet::Present))
            .add_observer(reset_level)
            .add_plugins(crate::combat::plugin);
    }
}

fn load_guard_script(mut runtime: ResMut<TarsiaRuntime>) {
    if !runtime.units.contains_key("Guard") {
        if let Err(errs) = runtime.reload_source(GUARD_SCRIPT_PATH, GUARD_OX) {
            error!("compilation error in {GUARD_SCRIPT_PATH}: {}", errs.join("; "));
        }
    }
}

/// Il movimento vero lo fa il character controller nel passo fisso: qui si
/// sceglie solo la velocità voluta e la direzione in cui guardare.
fn move_player(
    time: Res<Time>,
    matches: Res<MatchState>,
    intent: Res<PlayerIntent>,
    mut players: Query<(&mut Player, &mut CharacterInput, &CharacterState, &mut Transform)>,
) {
    // Mentre si aspetta di rinascere il personaggio è fermo.
    let alive = matches.respawn_in.is_none();
    let movement = if alive { intent.movement.clamp_length_max(1.0) } else { Vec2::ZERO };
    for (mut player, mut input, state, mut transform) in &mut players {
        player.invulnerable_secs = (player.invulnerable_secs - time.delta_secs()).max(0.0);
        let direction = FORWARD * movement.y + RIGHT * movement.x;
        input.velocity = direction * player.speed;
        if alive && intent.jump && state.grounded {
            input.jump_speed = player.jump_speed;
        }
        if direction != Vec3::ZERO {
            // Faces the direction it moves in.
            transform.rotation = facing(direction);
        }
    }
}

/// Aggiorna i campi di percezione delle guardie dentro `TarsiaRuntime`.
fn sense_for_guards(
    mut runtime: ResMut<TarsiaRuntime>,
    player: Query<&Transform, (With<Player>, Without<Enemy>)>,
    guards: Query<(Entity, &Enemy, &Transform)>,
) {
    let player = player.single().ok().map(|t| planar(t.translation));
    for (entity, enemy, transform) in &guards {
        let here = planar(transform.translation);
        let sees = player.is_some_and(|p| p.distance(here) <= enemy.sight);
        let on_patrol = here.distance(patrol_point(enemy)) < 0.3;
        if let Some(inst) = runtime.instances.get_mut(&entity) {
            inst.fields.insert("sees_player".into(), Value::Bool(sees));
            inst.fields.insert("on_patrol".into(), Value::Bool(on_patrol));
        }
    }
}

fn guard_state_of(runtime: &TarsiaRuntime, entity: Entity) -> &str {
    runtime
        .instances
        .get(&entity)
        .and_then(|inst| match inst.fields.get("current_state") {
            Some(Value::String(s)) => Some(s.as_str()),
            _ => None,
        })
        .unwrap_or("Patrol")
}

fn move_enemies(
    time: Res<Time>,
    runtime: Res<TarsiaRuntime>,
    player: Query<&Transform, (With<Player>, Without<Enemy>)>,
    mut enemies: Query<(Entity, &mut Enemy, &mut Transform, Option<&crate::combat::Stunned>), Without<Player>>,
    obstacles: Query<(&Obstacle, &Transform), (Without<Player>, Without<Enemy>)>,
) {
    let dt = time.delta_secs();
    let player = player.single().ok().map(|t| planar(t.translation));
    for (entity, mut enemy, mut transform, stunned) in &mut enemies {
        if crate::combat::is_stunned(stunned) {
            continue;
        }
        let here = planar(transform.translation);
        let next = match (guard_state_of(&runtime, entity), player) {
            ("Chase", Some(target)) => here + (target - here).clamp_length_max(enemy.chase_speed * dt),
            ("Return", _) => here + (patrol_point(&enemy) - here).clamp_length_max(enemy.patrol_speed * dt),
            _ => {
                enemy.patrol_time += dt;
                let goal = patrol_point(&enemy);
                here + (goal - here).clamp_length_max(enemy.patrol_speed * dt)
            }
        };
        let next = resolve_collisions(next, enemy.radius, &obstacles);
        transform.translation = over_ground(next, transform.translation.z);
    }
}

/// Il punto della pattuglia dove la guardia dovrebbe trovarsi: va avanti e
/// indietro (onda triangolare) lungo l'asse.
pub fn patrol_point(enemy: &Enemy) -> Vec2 {
    let length = 2.0 * enemy.patrol_extent;
    if length <= 0.0 || enemy.patrol_speed <= 0.0 {
        return planar(enemy.home);
    }
    let travelled = (enemy.patrol_time * enemy.patrol_speed) % (2.0 * length);
    let along = if travelled <= length { travelled } else { 2.0 * length - travelled };
    let axis = planar(enemy.patrol_axis).normalize_or_zero();
    planar(enemy.home) + axis * (along - enemy.patrol_extent)
}

fn collect_coins(
    matches: Res<MatchState>,
    player: Query<(&Player, &Transform)>,
    mut coins: Query<(&mut Coin, &Transform, &mut Visibility)>,
    mut flow: MessageWriter<GameFlow>,
) {
    if matches.respawn_in.is_some() {
        return;
    }
    let Ok((player, player_transform)) = player.single() else {
        return;
    };
    let here = planar(player_transform.translation);
    let mut picked = false;
    for (mut coin, transform, mut visibility) in &mut coins {
        if !coin.collected && here.distance(planar(transform.translation)) <= player.radius + 0.45 {
            coin.collected = true;
            *visibility = Visibility::Hidden;
            picked = true;
            flow.write(GameFlow::AddScore(1));
        }
    }
    let total = coins.iter().count();
    if picked && coins.iter().all(|(coin, ..)| coin.collected) {
        info!("victory: all {total} coins");
        flow.write(GameFlow::End { result: MatchResult::Won, reason: "all coins".into() });
    }
}

/// Il punteggio mostrato (anche fuori partita, per esempio dopo un caricamento).
fn count_coins(mut score: ResMut<Score>, coins: Query<&Coin>) {
    let total = coins.iter().count() as u32;
    let collected = coins.iter().filter(|c| c.collected).count() as u32;
    let next = Score { collected, total };
    if *score != next {
        *score = next;
    }
}

/// Raggio di cattura del cacciatore.
pub const HUNTER_RADIUS: f32 = 0.45;

pub(crate) fn check_defeat(
    matches: Res<MatchState>,
    player: Query<(&Player, &Transform)>,
    enemies: Query<(&Enemy, &Transform, Option<&crate::combat::Stunned>)>,
    hunters: Query<&Transform, With<crate::hunter::Hunter>>,
    mut flow: MessageWriter<GameFlow>,
    mut commands: Commands,
) {
    if matches.respawn_in.is_some() {
        return;
    }
    let Ok((player, player_transform)) = player.single() else {
        return;
    };
    if player.invulnerable_secs > 0.0 {
        return;
    }
    let here = planar(player_transform.translation);
    let by_guard = enemies.iter().any(|(enemy, t, stunned)| {
        // Sopra la testa della guardia non si viene presi: è il salto che la stordisce.
        let above = player_transform.translation.z > t.translation.z + enemy.radius * 0.9;
        !crate::combat::is_stunned(stunned) && !above && here.distance(planar(t.translation)) < player.radius + enemy.radius
    });
    let by_hunter = hunters.iter().any(|t| here.distance(planar(t.translation)) < player.radius + HUNTER_RADIUS);
    if by_guard || by_hunter {
        info!("caught by {}", if by_hunter { "the hunter" } else { "a guard" });
        flow.write(GameFlow::PlayerDied);
        if by_hunter {
            // Il cacciatore torna alla sua tana: non aspetta il giocatore sul
            // punto in cui rinasce.
            commands.trigger(crate::hunter::ResetHunters);
        }
    }
}

/// Nuova partita: rimette a posto il livello. Il flusso ha già riportato il
/// giocatore sul `PlayerStart`.
#[allow(clippy::type_complexity)]
fn reset_level(
    started: On<MatchStarted>,
    mut runtime: ResMut<TarsiaRuntime>,
    mut players: Query<(&mut Player, &mut CharacterState, &mut CharacterInput)>,
    mut enemies: Query<(Entity, &mut Enemy, &mut Transform), (Without<Player>, Without<Pushable>)>,
    mut coins: Query<(&mut Coin, &mut Visibility)>,
    mut pushables: Query<(&Pushable, &mut Transform, Option<&mut Velocity>), (Without<Player>, Without<Enemy>)>,
    mut commands: Commands,
) {
    for (mut player, mut state, mut input) in &mut players {
        player.invulnerable_secs = 0.0;
        *state = CharacterState::default();
        *input = CharacterInput::default();
    }
    for (pushable, mut transform, velocity) in &mut pushables {
        *transform = Transform::from_translation(pushable.home);
        if let Some(mut velocity) = velocity {
            *velocity = Velocity::default();
        }
    }
    for (entity, mut enemy, mut transform) in &mut enemies {
        enemy.patrol_time = 0.0;
        transform.translation = enemy.home;
        runtime.reset_entity_instance(entity, GUARD_SCRIPT_PATH, "Guard");
    }
    for (mut coin, mut visibility) in &mut coins {
        coin.collected = false;
        *visibility = Visibility::Inherited;
    }
    commands.trigger(crate::hunter::ResetHunters);
    info!("new match ({})", started.match_index);
}

/// Fuori dalla partita (pausa, fine) il personaggio non deve continuare con
/// l'ultima velocità chiesta.
fn stop_player(mut players: Query<&mut CharacterInput, With<Player>>) {
    for mut input in &mut players {
        *input = CharacterInput::default();
    }
}

/// Dopo essere rinato il giocatore è invulnerabile per un po'. Gira prima di
/// `check_defeat`, nello stesso frame in cui il flusso lo fa rinascere.
fn grant_invulnerability(mut players: Query<&mut Player>, matches: Res<MatchState>, mut was_waiting: Local<bool>) {
    let waiting = matches.respawn_in.is_some();
    if *was_waiting && !waiting {
        for mut player in &mut players {
            player.invulnerable_secs = 2.5;
        }
    }
    *was_waiting = waiting;
}

fn spin(time: Res<Time>, mut spinners: Query<(&Spinner, &mut Transform)>) {
    for (spinner, mut transform) in &mut spinners {
        transform.rotate_z(spinner.speed * time.delta_secs());
    }
}

/// The position on the ground.
pub fn planar(v: Vec3) -> Vec2 {
    ground(v)
}

/// Tiene un cerchio dentro l'arena e fuori dagli ostacoli.
fn resolve_collisions(
    mut position: Vec2,
    radius: f32,
    obstacles: &Query<(&Obstacle, &Transform), impl bevy::ecs::query::QueryFilter>,
) -> Vec2 {
    for (obstacle, transform) in obstacles {
        position = push_out_of_box(position, radius, planar(transform.translation), obstacle.half_extents);
    }
    clamp_to_arena(position, radius)
}

pub fn clamp_to_arena(position: Vec2, radius: f32) -> Vec2 {
    let limit = ARENA_HALF - radius;
    position.clamp(Vec2::splat(-limit), Vec2::splat(limit))
}

/// Se il cerchio (`position`, `radius`) entra nella scatola, lo spinge fuori
/// lungo la via più corta.
pub fn push_out_of_box(position: Vec2, radius: f32, center: Vec2, half: Vec2) -> Vec2 {
    let local = position - center;
    let closest = local.clamp(-half, half);
    let offset = local - closest;
    let distance = offset.length();
    if distance >= radius {
        return position;
    }
    if distance > f32::EPSILON {
        // Centro fuori dalla scatola: lo si allontana dal punto più vicino.
        return center + closest + offset / distance * radius;
    }
    // Centro dentro la scatola: si esce dal lato più vicino.
    let to_x = half.x - local.x.abs();
    let to_y = half.y - local.y.abs();
    if to_x < to_y {
        center + Vec2::new(local.x.signum() * (half.x + radius), local.y)
    } else {
        center + Vec2::new(local.x, local.y.signum() * (half.y + radius))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use oxide_runtime::gameplay::OxideGameplayPlugin;
    use oxide_runtime::physics::{OxidePhysicsPlugin, RigidBody};
    use std::time::Duration;

    const FRAME: Duration = Duration::from_millis(20);

    /// Un'app senza finestra né grafica, con fisica, gameplay framework e il
    /// tempo che avanza di 20 ms a frame. La partita è già iniziata. C'è solo
    /// il pavimento: muri e ostacoli li aggiunge chi serve.
    pub fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins((TransformPlugin, OxidePhysicsPlugin, OxideGameplayPlugin, GameRulesPlugin))
            .add_plugins(crate::hunter::plugin)
            // Without `InputPlugin`: the gameplay framework reads them to free the mouse.
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME));
        // Come `App::run`: alcuni plugin (l'interpolazione della fisica) si
        // completano qui.
        app.finish();
        app.cleanup();
        spawn_box(&mut app, Vec3::new(0.0, 0.0, -0.1), Vec3::new(30.0, 30.0, 0.2));
        app.world_mut().spawn((PlayerStart::default(), Transform::from_translation(PLAYER_SPAWN)));
        app.world_mut().spawn(player_bundle(Player::default()));
        app.update(); // il primo frame ha delta zero
        app.world_mut().write_message(GameFlow::StartMatch);
        app.update();
        app.update();
        assert_eq!(state(&app), GameState::Playing);
        app
    }

    pub fn state(app: &App) -> GameState {
        *app.world().resource::<State<GameState>>().get()
    }

    pub fn spawn_box(app: &mut App, center: Vec3, size: Vec3) -> Entity {
        app.world_mut()
            .spawn((RigidBody::Static, Collider::Cuboid { size }, Transform::from_translation(center)))
            .id()
    }

    /// Raggio della capsula del giocatore.
    fn capsule_radius() -> f32 {
        Player::default().radius - 0.1
    }

    fn spawn_coin(app: &mut App, at: Vec3) -> Entity {
        app.world_mut().spawn((Coin::default(), Transform::from_translation(at), Visibility::Inherited)).id()
    }

    pub fn player_position(app: &mut App) -> Vec3 {
        app.world_mut().query_filtered::<&Transform, With<Player>>().single(app.world()).unwrap().translation
    }

    pub fn run(app: &mut App, frames: u32, movement: Vec2) {
        for _ in 0..frames {
            app.world_mut().resource_mut::<PlayerIntent>().movement = movement;
            app.update();
        }
    }

    fn spawn_guard(app: &mut App, home: Vec3) -> Entity {
        app.world_mut()
            .spawn((Enemy { home, ..default() }, guard_script(), Transform::from_translation(home)))
            .id()
    }

    #[test]
    fn player_moves_and_jumps() {
        let mut app = app();
        run(&mut app, 50, Vec2::new(1.0, 0.0)); // 1 s to the right = +Y
        let position = player_position(&mut app);
        assert!((position.y - 6.0).abs() < 0.2 && position.x.abs() < 0.1, "{position}");
        run(&mut app, 50, Vec2::new(0.0, 1.0)); // 1 s forward = +X
        assert!(player_position(&mut app).x > 5.5);
        let rotation = app.world_mut().query_filtered::<&Transform, With<Player>>().single(app.world()).unwrap().rotation;
        assert!((rotation * FORWARD).abs_diff_eq(FORWARD, 1e-3), "faces where it goes");

        app.world_mut().resource_mut::<PlayerIntent>().jump = true;
        run(&mut app, 10, Vec2::ZERO);
        app.world_mut().resource_mut::<PlayerIntent>().jump = false;
        assert!(player_position(&mut app).z > 0.9, "jumps: {}", player_position(&mut app));
        run(&mut app, 60, Vec2::ZERO);
        assert!((player_position(&mut app).z - 0.5).abs() < 0.05, "lands again");
    }

    #[test]
    fn arena_and_obstacles_block_the_player() {
        let mut app = app();
        let obstacle = spawn_box(&mut app, Vec3::new(0.0, 3.0, 1.0), Vec3::new(2.0, 2.0, 2.0));
        app.world_mut().entity_mut(obstacle).insert(Obstacle { half_extents: Vec2::splat(1.0) });
        run(&mut app, 100, Vec2::new(1.0, 0.0));
        let x = player_position(&mut app).y;
        assert!(x <= 2.0 - capsule_radius() + 1e-3 && x > 1.4, "the obstacle must stop it: {x}");

        let mut app = self::app();
        spawn_box(&mut app, Vec3::new(0.0, -ARENA_HALF - 0.25, 0.3), Vec3::new(2.0 * ARENA_HALF, 0.5, 0.6));
        run(&mut app, 300, Vec2::new(-1.0, 0.0));
        let x = player_position(&mut app).y;
        assert!((x + (ARENA_HALF - capsule_radius())).abs() < 0.05, "the edge of the arena must stop it: {x}");
    }

    #[test]
    fn collecting_every_coin_wins_and_a_new_match_resets() {
        let mut app = app();
        let near = spawn_coin(&mut app, Vec3::new(0.0, 2.0, 0.5));
        spawn_coin(&mut app, Vec3::new(0.0, 4.0, 0.5));
        run(&mut app, 25, Vec2::X);
        assert_eq!(*app.world().resource::<Score>(), Score { collected: 1, total: 2 });
        assert_eq!(app.world().resource::<MatchState>().score, 1);
        assert_eq!(app.world().get::<Visibility>(near), Some(&Visibility::Hidden));
        assert_eq!(state(&app), GameState::Playing);

        run(&mut app, 25, Vec2::X);
        assert_eq!(state(&app), GameState::MatchOver);
        assert_eq!(app.world().resource::<MatchState>().result, Some(MatchResult::Won));

        // Once the match is over the rules stop: the character stops.
        run(&mut app, 10, Vec2::X);
        let stopped = player_position(&mut app);
        run(&mut app, 10, Vec2::X);
        assert!(player_position(&mut app).distance(stopped) < 0.15, "stopped");

        app.world_mut().write_message(GameFlow::StartMatch);
        // A few frames: the teleport must stick (physics does not undo it).
        run(&mut app, 10, Vec2::ZERO);
        assert_eq!(state(&app), GameState::Playing);
        assert_eq!(app.world().resource::<Score>().collected, 0);
        assert!(player_position(&mut app).distance(PLAYER_SPAWN) < 0.05);
        assert!(!app.world().get::<Coin>(near).unwrap().collected);
        assert_eq!(app.world().get::<Visibility>(near), Some(&Visibility::Inherited));
    }

    #[test]
    fn guard_state_machine_chases_catches_and_costs_a_life() {
        let mut app = app();
        let home = Vec3::new(0.0, 3.0, 0.5);
        let guard = spawn_guard(&mut app, home);
        run(&mut app, 3, Vec2::ZERO);
        assert_eq!(
            guard_state_of(app.world().resource::<TarsiaRuntime>(), guard),
            "Chase",
            "sees it at 3 m"
        );
        run(&mut app, 100, Vec2::ZERO);
        assert_eq!(app.world().resource::<MatchState>().lives_left, 2, "one life lost");
        assert_eq!(state(&app), GameState::Playing);

        // Respawned at the start point and invulnerable: the guard does not
        // catch it again at once even though it is there.
        run(&mut app, 60, Vec2::ZERO);
        assert!(app.world().resource::<MatchState>().respawn_in.is_none());
        assert_eq!(app.world().resource::<MatchState>().lives_left, 2);

        // With no lives left the match is lost.
        app.world_mut().resource_mut::<MatchState>().lives_left = 1;
        app.world_mut().query::<&mut Player>().single_mut(app.world_mut()).unwrap().invulnerable_secs = 0.0;
        run(&mut app, 100, Vec2::ZERO);
        assert_eq!(state(&app), GameState::MatchOver);
        assert_eq!(app.world().resource::<MatchState>().result, Some(MatchResult::Lost));

        // New match: the guard goes back home and the machine starts again.
        app.world_mut().write_message(GameFlow::StartMatch);
        run(&mut app, 2, Vec2::ZERO);
        let transform = app.world().get::<Transform>(guard).unwrap();
        assert!(transform.translation.distance(home) < 0.5, "{}", transform.translation);
    }

    #[test]
    fn guard_returns_to_patrol_after_losing_the_player() {
        let mut app = app();
        let guard = spawn_guard(&mut app, Vec3::new(0.0, 3.0, 0.5));
        run(&mut app, 3, Vec2::ZERO);
        assert_eq!(guard_state_of(app.world().resource::<TarsiaRuntime>(), guard), "Chase");
        // The player runs far away: after 1 s the guard goes back to patrolling.
        run(&mut app, 60, Vec2::new(-1.0, 0.0));
        let cur = guard_state_of(app.world().resource::<TarsiaRuntime>(), guard);
        assert!(matches!(cur, "Return" | "Patrol"), "{cur}");
        run(&mut app, 200, Vec2::ZERO);
        assert_eq!(guard_state_of(app.world().resource::<TarsiaRuntime>(), guard), "Patrol");
    }

    #[test]
    fn player_stays_on_the_floor_and_climbs_a_step() {
        let mut app = app();
        // A 20 cm step (below the 30 cm of the controller) at 2 m.
        spawn_box(&mut app, Vec3::new(0.0, 4.0, 0.1), Vec3::new(4.0, 4.0, 0.2));
        run(&mut app, 20, Vec2::ZERO);
        let rest = player_position(&mut app);
        assert!((rest.z - 0.5).abs() < 0.03, "standing on the floor: {rest}");
        run(&mut app, 35, Vec2::X); // ~4 m: halfway along the step
        let on_step = player_position(&mut app);
        assert!(on_step.y > 3.0 && (on_step.z - 0.7).abs() < 0.05, "on the step: {on_step}");
        let state = app.world_mut().query::<&CharacterState>().single(app.world()).unwrap();
        assert!(state.grounded);
    }

    #[test]
    fn player_pushes_a_crate() {
        let mut app = app();
        let start = Vec3::new(0.0, 2.0, 0.45);
        let crate_entity = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Collider::Cuboid { size: Vec3::splat(0.9) },
                oxide_runtime::physics::Mass(15.0),
                Transform::from_translation(start),
            ))
            .id();
        run(&mut app, 100, Vec2::X);
        let moved = app.world().get::<Transform>(crate_entity).unwrap().translation;
        assert!(moved.y > start.y + 2.0, "the crate must be pushed: {moved}");
        assert!(player_position(&mut app).y > 2.5);
    }

    #[test]
    fn enemy_out_of_sight_patrols() {
        let enemy = Enemy { home: Vec3::new(0.0, 0.0, 0.5), patrol_extent: 2.0, patrol_speed: 1.0, ..default() };
        let at = |t: f32| patrol_point(&Enemy { patrol_time: t, ..enemy.clone() });
        assert_eq!(at(0.0), Vec2::new(0.0, -2.0));
        assert_eq!(at(2.0), Vec2::new(0.0, 0.0));
        assert_eq!(at(4.0), Vec2::new(0.0, 2.0));
        assert_eq!(at(6.0), Vec2::new(0.0, 0.0));
        assert_eq!(at(8.0), Vec2::new(0.0, -2.0));
    }

    #[test]
    fn push_out_of_box_cases() {
        let center = Vec2::ZERO;
        let half = Vec2::splat(1.0);
        // Fuori e lontano: invariato.
        assert_eq!(push_out_of_box(Vec2::new(3.0, 0.0), 0.5, center, half), Vec2::new(3.0, 0.0));
        // Sovrapposto da destra: spinto a 1 + 0.5.
        assert_eq!(push_out_of_box(Vec2::new(1.2, 0.0), 0.5, center, half), Vec2::new(1.5, 0.0));
        // Centro dentro, vicino al lato alto.
        assert_eq!(push_out_of_box(Vec2::new(0.0, 0.9), 0.5, center, half), Vec2::new(0.0, 1.5));
    }
}
