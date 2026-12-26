//! Game rules: movement, collecting, guards, defeat and new match.
//! It does not depend on input, rendering or UI, so it also runs in tests with
//! `MinimalPlugins` (plus physics and the gameplay framework).
//!
//! The flow (menu, match, pause, end) is that of `oxide_gameplay`
//! ([`GameState`], [`MatchState`]); here there are only the rules of this
//! game, which run in [`GameplaySystems`] (that is, only in a match):
//!
//! - the character uses the character controller of `oxide_physics`;
//! - collecting all the coins wins ([`GameFlow::End`]);
//! - getting caught costs a life ([`GameFlow::PlayerDied`]); after a moment
//!   you respawn on the [`PlayerStart`], invulnerable for a few seconds;
//! - the red guards are driven by the Tarsia script `Content/ai/guard.ox`
//!   and move with simple rules; the purple hunter uses navmesh and
//!   Tarsia (`Content/ai/hunter.ox`).
//!
//! All the state lives in `Reflect` components and resources: it shows up
//! in the inspector, ends up in the saves and survives hot-restart.
//! For the same reason the collected coins are not destroyed but hidden.

use bevy::ecs::entity::EntityHashSet;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::physics::{CharacterController, CharacterInput, CharacterState, Collider, Velocity};
use oxide_runtime::axes::{FORWARD, RIGHT, facing, ground, over_ground};
use oxide_runtime::tarsia_lang::bevy_runtime::{TarsiaPlugin, TarsiaRuntime, TarsiaScript};
use oxide_runtime::tarsia_lang::vm::Value;

/// Half of the side of the square arena, in metres.
pub const ARENA_HALF: f32 = 10.0;

/// Tarsia source of the guards' state machine.
pub const GUARD_OX: &str = include_str!("../Content/ai/guard.ox");
pub const GUARD_SCRIPT_PATH: &str = "ai/guard.ox";

/// `TarsiaScript` component configured for the guard.
pub fn guard_script() -> TarsiaScript {
    TarsiaScript {
        script: GUARD_SCRIPT_PATH.into(),
        component: "Guard".into(),
        ..default()
    }
}

/// The character controlled by the player.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Hero {
    /// Metres per second.
    pub speed: f32,
    pub radius: f32,
    /// Vertical speed of the jump.
    pub jump_speed: f32,
    /// Seconds of invulnerability left (after respawning).
    pub invulnerable_secs: f32,
}

impl Default for Hero {
    fn default() -> Self {
        Self { speed: 6.0, radius: 0.5, jump_speed: 6.5, invulnerable_secs: 0.0 }
    }
}

/// Where the player spawns.
pub const PLAYER_SPAWN: Vec3 = Vec3::new(0.0, 0.0, 0.5);

/// A coin to collect.
#[derive(Component, Reflect, Debug, Clone, Default)]
#[reflect(Component, Default)]
pub struct Coin {
    pub collected: bool,
}

/// A guard: it patrols back and forth and chases the player when it
/// sees him. The state (patrol, chase, return) is decided by the state
/// machine `guard`; here there are the movement parameters. It has health
/// ([`crate::combat::Health`]): jumping on it stuns it.
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
#[require(crate::combat::Health)]
pub struct Enemy {
    pub patrol_speed: f32,
    pub chase_speed: f32,
    /// Distance within which it sees the player.
    pub sight: f32,
    pub radius: f32,
    /// Centre of the patrol and starting point.
    pub home: Vec3,
    /// Direction of the patrol (on the ground).
    pub patrol_axis: Vec3,
    /// Half of the length of the patrol.
    pub patrol_extent: f32,
    /// Position along the patrol, in seconds of walking.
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

/// A fixed box-shaped obstacle, which blocks the guards (the player
/// is blocked by its collider).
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

/// A dynamic object the player can push; at every new match it
/// goes back to its place.
#[derive(Component, Reflect, Debug, Clone, Default)]
#[reflect(Component, Default)]
pub struct Pushable {
    pub home: Vec3,
}

/// Makes an entity spin on itself (coins).
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Spinner {
    /// Radians per second.
    pub speed: f32,
}

impl Default for Spinner {
    fn default() -> Self {
        Self { speed: 2.0 }
    }
}

/// Coins of the current match.
#[derive(Resource, Reflect, Debug, Clone, Default, PartialEq, Eq)]
#[reflect(Resource, Default)]
pub struct Score {
    pub collected: u32,
    pub total: u32,
}

/// The heroes in the match, each with the person who plays it: there can be several, here
/// or on other machines, and the rules are the same for all.
#[derive(SystemParam)]
pub struct Playing<'w, 's> {
    players: Query<'w, 's, (&'static PlayerState, &'static PlayerInput)>,
}

impl Playing<'_, '_> {
    /// What the player of a hero does in this step. `None` while they wait to respawn.
    pub fn input(&self, controlled: Option<&ControlledBy>) -> Option<&PlayerInput> {
        let (player, input) = self.players.get(controlled?.0).ok()?;
        player.respawn_in.is_none().then_some(input)
    }

    pub fn alive(&self, controlled: Option<&ControlledBy>) -> bool {
        self.input(controlled).is_some()
    }
}

/// The character: rules, kinematic controller, capsule, respawn point of
/// the game flow and saving.
pub fn player_bundle(player: Hero) -> impl Bundle {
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

/// Order of the systems in the frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum GameSet {
    /// The keys of this machine: pause, saves.
    Input,
    /// Camera, UI and other things that show the state.
    Present,
}

/// Game rules, without input or graphics. Requires `OxideGameplayPlugin`.
pub struct GameRulesPlugin;

impl Plugin for GameRulesPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<TarsiaPlugin>() {
            app.add_plugins(TarsiaPlugin);
        }
        app.init_resource::<Score>()
            .insert_resource(GameMode {
                name: "Coin Rush".into(),
                time_limit_secs: 150.0,
                on_time_up: MatchResult::Lost,
                score_to_win: 0, // whoever collects all the coins wins (`collect_coins`)
                lives: 3,
                respawn_delay_secs: 1.0,
                ..default()
            })
            .add_systems(Startup, load_guard_script)
            .add_plugins(crate::input::actions)
            .configure_sets(Update, (GameSet::Input, GameSet::Present).chain())
            // The rules: in the fixed step, where the match is decided.
            .add_systems(
                FixedUpdate,
                (grant_invulnerability, sense_for_guards, move_enemies, collect_coins, check_defeat).chain().in_set(GameplaySystems),
            )
            // Also where the player of the hero is, so that it answers at once.
            .add_systems(FixedUpdate, move_hero.in_set(CharacterControlSystems))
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

/// The real movement is done by the character controller: here only the wanted speed and
/// the direction to look at are chosen.
fn move_hero(
    playing: Playing,
    mut heroes: Query<(&Hero, Option<&ControlledBy>, &mut CharacterInput, &CharacterState, &mut Transform), Without<Copied>>,
) {
    for (hero, controlled, mut input, state, mut transform) in &mut heroes {
        // While waiting to respawn the character stands still.
        let wish = playing.input(controlled);
        let movement = wish.map_or(Vec2::ZERO, |wish| wish.axis2d("move").clamp_length_max(1.0));
        let direction = FORWARD * movement.y + RIGHT * movement.x;
        input.velocity = direction * hero.speed;
        if state.grounded && wish.is_some_and(|wish| wish.just_pressed("jump")) {
            input.jump_speed = hero.jump_speed;
        }
        if direction != Vec3::ZERO {
            // Faces the direction it moves in.
            transform.rotation = facing(direction);
        }
    }
}

/// Updates the perception fields of the guards inside `TarsiaRuntime`.
fn sense_for_guards(
    mut runtime: ResMut<TarsiaRuntime>,
    heroes: Query<&Transform, (With<Hero>, Without<Enemy>)>,
    guards: Query<(Entity, &Enemy, &Transform)>,
) {
    for (entity, enemy, transform) in &guards {
        let here = planar(transform.translation);
        let sees = heroes.iter().any(|hero| planar(hero.translation).distance(here) <= enemy.sight);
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
    heroes: Query<&Transform, (With<Hero>, Without<Enemy>)>,
    mut enemies: Query<(Entity, &mut Enemy, &mut Transform, Option<&crate::combat::Stunned>), Without<Hero>>,
    obstacles: Query<(&Obstacle, &Transform), (Without<Hero>, Without<Enemy>)>,
) {
    let dt = time.delta_secs();
    for (entity, mut enemy, mut transform, stunned) in &mut enemies {
        if crate::combat::is_stunned(stunned) {
            continue;
        }
        let here = planar(transform.translation);
        let nearest = heroes.iter().map(|hero| planar(hero.translation)).min_by(|a, b| a.distance(here).total_cmp(&b.distance(here)));
        let next = match (guard_state_of(&runtime, entity), nearest) {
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

/// The point of the patrol where the guard should be: it goes back and
/// forth (triangle wave) along the axis.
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
    playing: Playing,
    heroes: Query<(Entity, &Hero, &Transform, Option<&ControlledBy>)>,
    mut coins: Query<(&mut Coin, &Transform, &mut Visibility)>,
    mut flow: MessageWriter<GameFlow>,
) {
    let mut picked = false;
    for (mut coin, transform, mut visibility) in coins.iter_mut().filter(|(coin, ..)| !coin.collected) {
        let near = |hero: &Hero, at: &Transform| planar(at.translation).distance(planar(transform.translation)) <= hero.radius + 0.45;
        let taker = heroes.iter().find(|(_, hero, at, controlled)| near(hero, at) && playing.alive(*controlled));
        if let Some((taker, ..)) = taker {
            coin.collected = true;
            *visibility = Visibility::Hidden;
            picked = true;
            flow.write(GameFlow::AddScore { points: 1, player: Some(taker) });
        }
    }
    let total = coins.iter().count();
    if picked && coins.iter().all(|(coin, ..)| coin.collected) {
        info!("victory: all {total} coins");
        flow.write(GameFlow::End { result: MatchResult::Won, reason: "all coins".into() });
    }
}

/// The score shown (also outside a match, for example after a load).
fn count_coins(mut score: ResMut<Score>, coins: Query<&Coin>) {
    let total = coins.iter().count() as u32;
    let collected = coins.iter().filter(|c| c.collected).count() as u32;
    let next = Score { collected, total };
    if *score != next {
        *score = next;
    }
}

/// Catch radius of the hunter.
pub const HUNTER_RADIUS: f32 = 0.45;

pub(crate) fn check_defeat(
    playing: Playing,
    heroes: Query<(Entity, &Hero, &Transform, Option<&ControlledBy>)>,
    enemies: Query<(&Enemy, &Transform, Option<&crate::combat::Stunned>)>,
    hunters: Query<&Transform, With<crate::hunter::Hunter>>,
    mut flow: MessageWriter<GameFlow>,
    mut commands: Commands,
) {
    for (entity, hero, at, controlled) in &heroes {
        if hero.invulnerable_secs > 0.0 || !playing.alive(controlled) {
            continue;
        }
        let here = planar(at.translation);
        let by_guard = enemies.iter().any(|(enemy, t, stunned)| {
            // Above the guard's head one is not caught: it is the jump that stuns it.
            let above = at.translation.z > t.translation.z + enemy.radius * 0.9;
            !crate::combat::is_stunned(stunned) && !above && here.distance(planar(t.translation)) < hero.radius + enemy.radius
        });
        let by_hunter = hunters.iter().any(|t| here.distance(planar(t.translation)) < hero.radius + HUNTER_RADIUS);
        if by_guard || by_hunter {
            info!("caught by {}", if by_hunter { "the hunter" } else { "a guard" });
            flow.write(GameFlow::PlayerDied(Some(entity)));
            if by_hunter {
                // The hunter goes back to its den: it does not wait for the player at the
                // point where he respawns.
                commands.trigger(crate::hunter::ResetHunters);
            }
        }
    }
}

/// New match: puts the level back in place. The flow has already brought the
/// player back to the `PlayerStart`.
#[allow(clippy::type_complexity)]
fn reset_level(
    started: On<MatchStarted>,
    mut runtime: ResMut<TarsiaRuntime>,
    mut players: Query<(&mut Hero, &mut CharacterState, &mut CharacterInput)>,
    mut enemies: Query<(Entity, &mut Enemy, &mut Transform), (Without<Hero>, Without<Pushable>)>,
    mut coins: Query<(&mut Coin, &mut Visibility)>,
    mut pushables: Query<(&Pushable, &mut Transform, Option<&mut Velocity>), (Without<Hero>, Without<Enemy>)>,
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

/// Outside the match (pause, end) the character must not continue with
/// the last speed asked.
fn stop_player(mut players: Query<&mut CharacterInput, With<Hero>>) {
    for mut input in &mut players {
        *input = CharacterInput::default();
    }
}

/// Who comes back after being caught is invulnerable for a while. It runs before
/// `check_defeat`, in the first step in which they are there again.
fn grant_invulnerability(
    time: Res<Time>,
    mode: Res<GameMode>,
    players: Query<(Entity, &PlayerState)>,
    mut heroes: Query<(&mut Hero, &ControlledBy)>,
    mut waited: Local<EntityHashSet>,
) {
    for (mut hero, controlled) in &mut heroes {
        hero.invulnerable_secs = (hero.invulnerable_secs - time.delta_secs()).max(0.0);
        if waited.remove(&controlled.0) && players.get(controlled.0).is_ok_and(|(_, player)| player.respawn_in.is_none() && player.lives_left < mode.lives) {
            hero.invulnerable_secs = 2.5;
        }
    }
    waited.extend(players.iter().filter(|(_, player)| player.respawn_in.is_some()).map(|(entity, _)| entity));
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

/// Keeps a circle inside the arena and out of the obstacles.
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

/// If the circle (`position`, `radius`) enters the box, it pushes it out
/// along the shortest way.
pub fn push_out_of_box(position: Vec2, radius: f32, center: Vec2, half: Vec2) -> Vec2 {
    let local = position - center;
    let closest = local.clamp(-half, half);
    let offset = local - closest;
    let distance = offset.length();
    if distance >= radius {
        return position;
    }
    if distance > f32::EPSILON {
        // Centre outside the box: it is moved away from the closest point.
        return center + closest + offset / distance * radius;
    }
    // Centre inside the box: it exits from the nearest side.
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

    /// A windowless, graphics-less app, with physics, gameplay framework and the
    /// time advancing 20 ms per frame. The match has already started. There is only
    /// the floor: walls and obstacles are added by whoever needs them.
    pub fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins((TransformPlugin, OxidePhysicsPlugin, OxideGameplayPlugin, GameRulesPlugin))
            .add_plugins(crate::hunter::plugin)
            // Without `InputPlugin`: the gameplay framework reads them to free the mouse.
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .insert_resource(TimeUpdateStrategy::ManualDuration(FRAME));
        // Like `App::run`: some plugins (physics interpolation) are
        // completed here.
        app.finish();
        app.cleanup();
        spawn_box(&mut app, Vec3::new(0.0, 0.0, -0.1), Vec3::new(30.0, 30.0, 0.2));
        app.world_mut().spawn((PlayerStart::default(), Transform::from_translation(PLAYER_SPAWN)));
        app.world_mut().spawn(player_bundle(Hero::default()));
        app.update(); // the first frame has zero delta
        app.world_mut().write_message(GameFlow::StartMatch);
        app.update();
        app.update();
        assert_eq!(state(&app), GameState::Playing);
        // As `crate::input` does in a match.
        app.world_mut().resource_mut::<InputMap>().set_context_active("gameplay", true);
        app.update();
        app
    }

    /// Two heroes: each does what its player says, and falls alone.
    #[test]
    fn two_players_collect_and_fall_alone() {
        let mut app = app();
        app.insert_resource(PlayerSpawner::new(|commands, at| commands.spawn(player_bundle(Hero::default())).insert(at).id()));
        app.insert_resource(LocalPlayers(2));
        app.world_mut().write_message(GameFlow::StartMatch);
        run(&mut app, 5, Vec2::ZERO);
        let mut both: Vec<(u32, Entity, Entity)> = app
            .world_mut()
            .query::<(&PlayerState, Entity, &Controls)>()
            .iter(app.world())
            .map(|(player, entity, controls)| (player.number, entity, controls.pawn().unwrap()))
            .collect();
        both.sort();
        let at = |app: &App, index: usize| app.world().get::<Transform>(both[index].2).unwrap().translation;
        app.world_mut().get_mut::<LocalPlayer>(both[1].1).unwrap().injected.hold("move", Vec2::Y);
        let before = (at(&app, 0), at(&app, 1));
        let coin = spawn_coin(&mut app, before.1 + FORWARD * 3.0);
        // Not the last one: that would be the end of the match.
        spawn_coin(&mut app, Vec3::new(-8.0, -8.0, 0.5));
        run(&mut app, 30, Vec2::ZERO);
        assert!(at(&app, 0).distance(before.0) < 0.1 && at(&app, 1).x > before.1.x + 2.5, "{} {}", at(&app, 0), at(&app, 1));
        assert!(app.world().get::<Coin>(coin).unwrap().collected);
        let scores = |app: &mut App| {
            let mut all: Vec<(u32, i64, u32)> = app.world_mut().query::<&PlayerState>().iter(app.world()).map(|player| (player.number, player.score, player.lives_left)).collect();
            all.sort();
            all
        };
        assert_eq!(scores(&mut app), [(1, 0, 3), (2, 1, 3)]);
        app.world_mut().write_message(GameFlow::PlayerDied(Some(both[1].2)));
        run(&mut app, 2, Vec2::ZERO);
        assert_eq!(scores(&mut app), [(1, 0, 3), (2, 1, 2)]);
        assert!(app.world().get_entity(both[0].2).is_ok());
    }

    pub fn state(app: &App) -> GameState {
        *app.world().resource::<State<GameState>>().get()
    }

    pub fn spawn_box(app: &mut App, center: Vec3, size: Vec3) -> Entity {
        app.world_mut()
            .spawn((RigidBody::Static, Collider::Cuboid { size }, Transform::from_translation(center)))
            .id()
    }

    /// Radius of the player's capsule.
    fn capsule_radius() -> f32 {
        Hero::default().radius - 0.1
    }

    fn spawn_coin(app: &mut App, at: Vec3) -> Entity {
        app.world_mut().spawn((Coin::default(), Transform::from_translation(at), Visibility::Inherited)).id()
    }

    /// Who plays.
    pub fn person(app: &mut App) -> Mut<'_, PlayerState> {
        app.world_mut().query::<&mut PlayerState>().single_mut(app.world_mut()).unwrap()
    }

    pub fn player_position(app: &mut App) -> Vec3 {
        app.world_mut().query_filtered::<&Transform, With<Hero>>().single(app.world()).unwrap().translation
    }

    pub fn run(app: &mut App, frames: u32, movement: Vec2) {
        for _ in 0..frames {
            app.world_mut().resource_mut::<InjectedInput>().hold("move", movement);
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
        let rotation = app.world_mut().query_filtered::<&Transform, With<Hero>>().single(app.world()).unwrap().rotation;
        assert!((rotation * FORWARD).abs_diff_eq(FORWARD, 1e-3), "faces where it goes");

        app.world_mut().resource_mut::<InjectedInput>().tap("jump");
        run(&mut app, 10, Vec2::ZERO);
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
        assert_eq!(person(&mut app).lives_left, 2, "one life lost");
        assert_eq!(state(&app), GameState::Playing);

        // Respawned at the start point and invulnerable: the guard does not
        // catch it again at once even though it is there.
        run(&mut app, 60, Vec2::ZERO);
        assert!(person(&mut app).respawn_in.is_none());
        assert_eq!(person(&mut app).lives_left, 2);

        // With no lives left the match is lost.
        person(&mut app).lives_left = 1;
        app.world_mut().query::<&mut Hero>().single_mut(app.world_mut()).unwrap().invulnerable_secs = 0.0;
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
        // Outside and far: unchanged.
        assert_eq!(push_out_of_box(Vec2::new(3.0, 0.0), 0.5, center, half), Vec2::new(3.0, 0.0));
        // Overlapping from the right: pushed to 1 + 0.5.
        assert_eq!(push_out_of_box(Vec2::new(1.2, 0.0), 0.5, center, half), Vec2::new(1.5, 0.0));
        // Centre inside, near the top side.
        assert_eq!(push_out_of_box(Vec2::new(0.0, 0.9), 0.5, center, half), Vec2::new(0.0, 1.5));
    }
}
