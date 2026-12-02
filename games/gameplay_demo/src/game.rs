//! Regole del gioco: movimento, collisioni, raccolta, nemici, vittoria e
//! sconfitta. Non dipende da input, rendering o UI, quindi gira anche nei test
//! con `MinimalPlugins` (più la fisica).
//!
//! Il personaggio si muove con il character controller di `oxide_physics`:
//! muri, pilastri, casse e rampe sono collider veri, e le casse si spingono.
//! I nemici restano su regole semplici (cerchi contro gli [`Obstacle`]).
//!
//! Tutto lo stato sta in componenti e risorse `Reflect`: compare
//! nell'inspector dell'editor e sopravvive all'hot-restart di `oxide-dev`.
//! Per lo stesso motivo le monete raccolte non vengono distrutte ma nascoste:
//! l'entità resta, con il suo nome, e il riavvio della partita la riattiva.

use bevy::prelude::*;
use oxide_runtime::physics::{CharacterController, CharacterInput, CharacterState, Collider, Velocity};

/// Metà del lato dell'arena quadrata, in metri.
pub const ARENA_HALF: f32 = 10.0;

/// Il personaggio controllato dal giocatore.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Player {
    /// Metri al secondo.
    pub speed: f32,
    pub radius: f32,
    /// Dove riparte a ogni nuova partita.
    pub spawn: Vec3,
}

impl Default for Player {
    fn default() -> Self {
        Self { speed: 6.0, radius: 0.5, spawn: Vec3::new(0.0, 0.5, 0.0) }
    }
}

/// Una moneta da raccogliere.
#[derive(Component, Reflect, Debug, Clone, Default)]
#[reflect(Component, Default)]
pub struct Coin {
    pub collected: bool,
}

/// Un nemico che pattuglia avanti e indietro e insegue il giocatore quando lo vede.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Enemy {
    pub patrol_speed: f32,
    pub chase_speed: f32,
    /// Distanza entro cui insegue il giocatore.
    pub sight: f32,
    pub radius: f32,
    /// Centro della pattuglia e punto di partenza.
    pub home: Vec3,
    /// Direzione della pattuglia (sul piano XZ).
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
            patrol_axis: Vec3::X,
            patrol_extent: 4.0,
            patrol_time: 0.0,
        }
    }
}

/// Un ostacolo fisso a forma di scatola, che blocca i nemici (il giocatore lo
/// blocca il suo collider).
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Obstacle {
    /// Metà delle dimensioni sul piano XZ.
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

/// Punteggio della partita in corso.
#[derive(Resource, Reflect, Debug, Clone, Default, PartialEq, Eq)]
#[reflect(Resource, Default)]
pub struct Score {
    pub collected: u32,
    pub total: u32,
}

#[derive(Resource, Reflect, Debug, Clone, Copy, Default, PartialEq, Eq)]
#[reflect(Resource, Default)]
pub enum GamePhase {
    #[default]
    Playing,
    Won,
    Lost,
}

/// Cosa vuole fare il giocatore in questo frame. La scrive `input.rs` (o un
/// test), la consumano le regole.
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq)]
pub struct PlayerIntent {
    /// Direzione sul piano: x verso destra, y in avanti (verso -Z). Lunghezza ≤ 1.
    pub movement: Vec2,
    pub restart: bool,
}

/// Input simulato: si somma a tastiera e gamepad. Serve a pilotare il gioco
/// da fuori (BRP, editor, agenti, test) senza toccare la finestra:
/// `world.insert_resources` con `{"movement": [x, y], "restart": true}`.
#[derive(Resource, Reflect, Debug, Clone, Copy, Default, PartialEq)]
#[reflect(Resource, Default)]
pub struct ScriptedInput {
    pub movement: Vec2,
    /// Consumato al primo frame.
    pub restart: bool,
}

/// Il personaggio: regole, controller cinematico e la sua capsula.
pub fn player_bundle(player: Player) -> impl Bundle {
    let radius = player.radius - 0.1;
    (
        Transform::from_translation(player.spawn),
        CharacterController::default(),
        Collider::Capsule { radius, height: 1.0 },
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

/// Regole del gioco, senza input né grafica.
pub struct GameRulesPlugin;

impl Plugin for GameRulesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Score>()
            .init_resource::<GamePhase>()
            .init_resource::<PlayerIntent>()
            .init_resource::<ScriptedInput>()
            .configure_sets(Update, (GameSet::Input, GameSet::Simulate, GameSet::Present).chain())
            .add_systems(
                Update,
                (
                    restart_match,
                    move_player,
                    move_enemies,
                    collect_coins,
                    check_defeat,
                    spin,
                )
                    .chain()
                    .in_set(GameSet::Simulate),
            );
    }
}

/// Il movimento vero lo fa il character controller nel passo fisso: qui si
/// sceglie solo la velocità voluta e la direzione in cui guardare.
fn move_player(
    phase: Res<GamePhase>,
    intent: Res<PlayerIntent>,
    mut players: Query<(&Player, &mut CharacterInput, &mut Transform)>,
) {
    let movement = if *phase == GamePhase::Playing { intent.movement.clamp_length_max(1.0) } else { Vec2::ZERO };
    for (player, mut input, mut transform) in &mut players {
        let direction = Vec3::new(movement.x, 0.0, -movement.y);
        input.velocity = direction * player.speed;
        if direction != Vec3::ZERO {
            // Guarda nella direzione in cui si muove.
            transform.rotation = Transform::IDENTITY.looking_to(direction, Vec3::Y).rotation;
        }
    }
}

fn move_enemies(
    time: Res<Time>,
    phase: Res<GamePhase>,
    player: Query<&Transform, (With<Player>, Without<Enemy>)>,
    mut enemies: Query<(&mut Enemy, &mut Transform), Without<Player>>,
    obstacles: Query<(&Obstacle, &Transform), (Without<Player>, Without<Enemy>)>,
) {
    if *phase != GamePhase::Playing {
        return;
    }
    let dt = time.delta_secs();
    let player = player.single().ok().map(|t| planar(t.translation));
    for (mut enemy, mut transform) in &mut enemies {
        let here = planar(transform.translation);
        let chasing = player.filter(|p| p.distance(here) <= enemy.sight);
        let next = match chasing {
            Some(target) => here + (target - here).clamp_length_max(enemy.chase_speed * dt),
            None => {
                enemy.patrol_time += dt;
                let goal = patrol_point(&enemy);
                here + (goal - here).clamp_length_max(enemy.patrol_speed * dt)
            }
        };
        let next = resolve_collisions(next, enemy.radius, &obstacles);
        transform.translation = Vec3::new(next.x, transform.translation.y, next.y);
    }
}

/// Il punto della pattuglia dove il nemico dovrebbe trovarsi: va avanti e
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
    mut score: ResMut<Score>,
    mut phase: ResMut<GamePhase>,
    player: Query<(&Player, &Transform)>,
    mut coins: Query<(&mut Coin, &Transform, &mut Visibility)>,
) {
    score.total = coins.iter().count() as u32;
    if *phase != GamePhase::Playing {
        return;
    }
    let Ok((player, player_transform)) = player.single() else {
        return;
    };
    let here = planar(player_transform.translation);
    for (mut coin, transform, mut visibility) in &mut coins {
        if !coin.collected && here.distance(planar(transform.translation)) <= player.radius + 0.45 {
            coin.collected = true;
            *visibility = Visibility::Hidden;
        }
    }
    score.collected = coins.iter().filter(|(coin, ..)| coin.collected).count() as u32;
    if score.total > 0 && score.collected == score.total {
        *phase = GamePhase::Won;
        info!("vittoria: {} monete su {}", score.collected, score.total);
    }
}

fn check_defeat(
    mut phase: ResMut<GamePhase>,
    player: Query<(&Player, &Transform)>,
    enemies: Query<(&Enemy, &Transform)>,
) {
    if *phase != GamePhase::Playing {
        return;
    }
    let Ok((player, player_transform)) = player.single() else {
        return;
    };
    let here = planar(player_transform.translation);
    let caught = enemies
        .iter()
        .any(|(enemy, t)| here.distance(planar(t.translation)) < player.radius + enemy.radius);
    if caught {
        *phase = GamePhase::Lost;
        info!("sconfitta: preso da un nemico");
    }
}

/// Riporta tutto all'inizio: posizioni di partenza, monete visibili, punteggio a zero.
fn restart_match(
    mut intent: ResMut<PlayerIntent>,
    mut phase: ResMut<GamePhase>,
    mut score: ResMut<Score>,
    mut players: Query<(&Player, &mut Transform, &mut CharacterState), (Without<Enemy>, Without<Coin>, Without<Pushable>)>,
    mut enemies: Query<(&mut Enemy, &mut Transform), (Without<Player>, Without<Coin>, Without<Pushable>)>,
    mut coins: Query<(&mut Coin, &mut Visibility)>,
    mut pushables: Query<(&Pushable, &mut Transform, Option<&mut Velocity>), (Without<Player>, Without<Enemy>)>,
) {
    if !intent.restart {
        return;
    }
    intent.restart = false;
    for (player, mut transform, mut state) in &mut players {
        *transform = Transform::from_translation(player.spawn);
        *state = CharacterState::default();
    }
    for (pushable, mut transform, velocity) in &mut pushables {
        *transform = Transform::from_translation(pushable.home);
        if let Some(mut velocity) = velocity {
            *velocity = Velocity::default();
        }
    }
    for (mut enemy, mut transform) in &mut enemies {
        enemy.patrol_time = 0.0;
        transform.translation = enemy.home;
    }
    for (mut coin, mut visibility) in &mut coins {
        coin.collected = false;
        *visibility = Visibility::Inherited;
    }
    score.collected = 0;
    *phase = GamePhase::Playing;
    info!("nuova partita");
}

fn spin(time: Res<Time>, mut spinners: Query<(&Spinner, &mut Transform)>) {
    for (spinner, mut transform) in &mut spinners {
        transform.rotate_y(spinner.speed * time.delta_secs());
    }
}

/// La posizione sul piano XZ.
pub fn planar(v: Vec3) -> Vec2 {
    Vec2::new(v.x, v.z)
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
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;
    use oxide_runtime::physics::{OxidePhysicsPlugin, RigidBody};
    use std::time::Duration;

    const FRAME: Duration = Duration::from_millis(20);

    /// Un'app senza finestra né grafica, con la fisica e il tempo che avanza
    /// di 20 ms a frame. C'è solo il pavimento: muri e ostacoli li aggiunge
    /// chi serve.
    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins((TransformPlugin, OxidePhysicsPlugin, GameRulesPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME));
        spawn_box(&mut app, Vec3::new(0.0, -0.1, 0.0), Vec3::new(30.0, 0.2, 30.0));
        app.world_mut().spawn(player_bundle(Player::default()));
        app.update(); // il primo frame ha delta zero
        app
    }

    fn spawn_box(app: &mut App, center: Vec3, size: Vec3) -> Entity {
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

    fn player_position(app: &mut App) -> Vec3 {
        app.world_mut().query_filtered::<&Transform, With<Player>>().single(app.world()).unwrap().translation
    }

    fn run(app: &mut App, frames: u32, movement: Vec2) {
        for _ in 0..frames {
            app.world_mut().resource_mut::<PlayerIntent>().movement = movement;
            app.update();
        }
    }

    #[test]
    fn player_moves_with_intent() {
        let mut app = app();
        run(&mut app, 50, Vec2::new(1.0, 0.0)); // 1 s verso destra
        let position = player_position(&mut app);
        assert!((position.x - 6.0).abs() < 0.2, "{position}");
        run(&mut app, 50, Vec2::new(0.0, 1.0)); // 1 s in avanti = -Z
        assert!(player_position(&mut app).z < -5.5);
    }

    #[test]
    fn arena_and_obstacles_block_the_player() {
        let mut app = app();
        let obstacle = spawn_box(&mut app, Vec3::new(3.0, 1.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
        app.world_mut().entity_mut(obstacle).insert(Obstacle { half_extents: Vec2::splat(1.0) });
        run(&mut app, 100, Vec2::new(1.0, 0.0));
        let x = player_position(&mut app).x;
        assert!(x <= 2.0 - capsule_radius() + 1e-3 && x > 1.4, "l'ostacolo deve fermarlo: {x}");

        let mut app = self::app();
        spawn_box(&mut app, Vec3::new(-ARENA_HALF - 0.25, 0.3, 0.0), Vec3::new(0.5, 0.6, 2.0 * ARENA_HALF));
        run(&mut app, 300, Vec2::new(-1.0, 0.0));
        let x = player_position(&mut app).x;
        assert!((x + (ARENA_HALF - capsule_radius())).abs() < 0.05, "il bordo dell'arena deve fermarlo: {x}");
    }

    #[test]
    fn collecting_every_coin_wins_and_restart_resets() {
        let mut app = app();
        let near = spawn_coin(&mut app, Vec3::new(2.0, 0.5, 0.0));
        spawn_coin(&mut app, Vec3::new(4.0, 0.5, 0.0));
        run(&mut app, 25, Vec2::X);
        assert_eq!(*app.world().resource::<Score>(), Score { collected: 1, total: 2 });
        assert_eq!(app.world().get::<Visibility>(near), Some(&Visibility::Hidden));
        assert_eq!(*app.world().resource::<GamePhase>(), GamePhase::Playing);

        run(&mut app, 25, Vec2::X);
        assert_eq!(*app.world().resource::<GamePhase>(), GamePhase::Won);

        // A partita finita il personaggio non si muove più.
        let stopped = player_position(&mut app);
        run(&mut app, 10, Vec2::X);
        assert!(player_position(&mut app).distance(stopped) < 0.15, "si ferma subito");
        let stopped = player_position(&mut app);
        run(&mut app, 10, Vec2::X);
        assert!(player_position(&mut app).distance(stopped) < 1e-3);

        *app.world_mut().resource_mut::<PlayerIntent>() = PlayerIntent { movement: Vec2::ZERO, restart: true };
        app.update();
        assert_eq!(*app.world().resource::<GamePhase>(), GamePhase::Playing);
        assert_eq!(app.world().resource::<Score>().collected, 0);
        assert_eq!(player_position(&mut app), Player::default().spawn);
        assert!(!app.world().get::<Coin>(near).unwrap().collected);
        assert_eq!(app.world().get::<Visibility>(near), Some(&Visibility::Inherited));
    }

    #[test]
    fn enemy_chases_and_catches_the_player() {
        let mut app = app();
        let home = Vec3::new(3.0, 0.5, 0.0);
        app.world_mut().spawn((Enemy { home, ..default() }, Transform::from_translation(home)));
        run(&mut app, 200, Vec2::ZERO); // il giocatore resta fermo, a 3 m: dentro la vista
        assert_eq!(*app.world().resource::<GamePhase>(), GamePhase::Lost);

        app.world_mut().resource_mut::<PlayerIntent>().restart = true;
        app.update();
        assert_eq!(*app.world().resource::<GamePhase>(), GamePhase::Playing);
        let enemy = app.world_mut().query::<(&Enemy, &Transform)>().single(app.world()).unwrap();
        assert!(enemy.1.translation.distance(home) < 0.2, "il nemico torna a casa");
    }

    #[test]
    fn player_stays_on_the_floor_and_climbs_a_step() {
        let mut app = app();
        // Un gradino di 20 cm (sotto i 30 cm del controller) a 2 m.
        spawn_box(&mut app, Vec3::new(4.0, 0.1, 0.0), Vec3::new(4.0, 0.2, 4.0));
        run(&mut app, 20, Vec2::ZERO);
        let rest = player_position(&mut app);
        assert!((rest.y - 0.5).abs() < 0.03, "in piedi sul pavimento: {rest}");
        run(&mut app, 35, Vec2::X); // ~4 m: a metà del gradino
        let on_step = player_position(&mut app);
        assert!(on_step.x > 3.0 && (on_step.y - 0.7).abs() < 0.05, "sul gradino: {on_step}");
        let state = app.world_mut().query::<&CharacterState>().single(app.world()).unwrap();
        assert!(state.grounded);
    }

    #[test]
    fn player_pushes_a_crate() {
        let mut app = app();
        let start = Vec3::new(2.0, 0.45, 0.0);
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
        assert!(moved.x > start.x + 2.0, "la cassa deve essere spinta: {moved}");
        assert!(player_position(&mut app).x > 2.5);
    }

    #[test]
    fn enemy_out_of_sight_patrols() {
        let enemy = Enemy { home: Vec3::new(0.0, 0.5, 0.0), patrol_extent: 2.0, patrol_speed: 1.0, ..default() };
        let at = |t: f32| patrol_point(&Enemy { patrol_time: t, ..enemy.clone() });
        assert_eq!(at(0.0), Vec2::new(-2.0, 0.0));
        assert_eq!(at(2.0), Vec2::new(0.0, 0.0));
        assert_eq!(at(4.0), Vec2::new(2.0, 0.0));
        assert_eq!(at(6.0), Vec2::new(0.0, 0.0));
        assert_eq!(at(8.0), Vec2::new(-2.0, 0.0));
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
