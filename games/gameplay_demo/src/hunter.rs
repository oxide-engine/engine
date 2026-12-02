//! Il cacciatore: un nemico che si muove sulla navmesh e decide con un
//! behavior tree (`Content/ai/hunter.bt.ron`).
//!
//! - `sense_player` scrive nel [`Blackboard`] se vede il giocatore (entro
//!   `sight` e senza ostacoli in mezzo: raggio della fisica) e dove l'ha visto
//!   l'ultima volta;
//! - `drive_hunters` esegue le azioni dell'albero: `chase`, `investigate`,
//!   `next_waypoint`, `move_to_waypoint`. Si muove dando una destinazione al
//!   suo [`NavAgent`], che calcola il percorso sulla navmesh e guida il
//!   character controller.

use bevy::prelude::*;
use oxide_runtime::gameplay::ai::ActionOutcome;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::physics::{CharacterInput, PhysicsQuery, QueryFilter};

use crate::game::Player;

/// Il behavior tree del cacciatore, scritto in RON.
pub const HUNTER_BT: &str = include_str!("../Content/ai/hunter.bt.ron");

#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Hunter {
    /// Distanza a cui vede il giocatore (se niente è in mezzo).
    pub sight: f32,
    pub chase_speed: f32,
    pub patrol_speed: f32,
    /// Il giro di pattuglia.
    pub waypoints: Vec<Vec3>,
    /// Indice del punto verso cui va.
    pub next_waypoint: usize,
    /// Dove torna a ogni nuova partita.
    pub home: Vec3,
}

impl Default for Hunter {
    fn default() -> Self {
        Self { sight: 7.0, chase_speed: 3.3, patrol_speed: 2.2, waypoints: Vec::new(), next_waypoint: 0, home: Vec3::ZERO }
    }
}

/// Rimette i cacciatori al punto di partenza (nuova partita).
#[derive(Event, Clone, Debug)]
pub struct ResetHunters;

pub fn plugin(app: &mut App) {
    let tree = BehaviorTree::from_ron("hunter", HUNTER_BT).expect("hunter.bt.ron valido");
    app.add_behavior_tree(tree)
        .add_systems(Update, (sense_player, drive_hunters).chain().in_set(GameplaySystems))
        .add_observer(reset_hunters);
}

fn sense_player(
    physics: PhysicsQuery,
    player: Query<(Entity, &Transform), With<Player>>,
    mut hunters: Query<(Entity, &Hunter, &Transform, &mut Blackboard), Without<Player>>,
) {
    let Ok((player_entity, player)) = player.single() else {
        return;
    };
    for (entity, hunter, transform, mut blackboard) in &mut hunters {
        let eye = transform.translation + Vec3::Y * 0.3;
        let target = player.translation + Vec3::Y * 0.3;
        let distance = eye.distance(target);
        let visible = distance <= hunter.sight
            && Dir3::new(target - eye).is_ok_and(|dir| {
                // Qualcosa in mezzo (pilastri, casse) nasconde il giocatore.
                let filter = QueryFilter::excluding([entity, player_entity]).without_sensors();
                physics.raycast(eye, dir, distance, &filter).is_none()
            });
        blackboard.set("player_visible", visible);
        if visible {
            blackboard.set("last_seen", player.translation);
        }
    }
}

/// È arrivato alla destinazione chiesta (e non a una vecchia)?
fn arrived(path: &NavPath, destination: Vec3) -> Option<bool> {
    if path.goal.distance(destination) > 0.01 {
        return None; // percorso non ancora ricalcolato
    }
    match path.status {
        NavPathStatus::Arrived => Some(true),
        NavPathStatus::Unreachable => Some(false),
        _ => None,
    }
}

fn drive_hunters(
    player: Query<&Transform, With<Player>>,
    mut hunters: Query<(&mut Hunter, &mut BehaviorTreeRunner, &mut Blackboard, &mut NavAgent, &NavPath)>,
) {
    let player = player.single().ok().map(|t| t.translation);
    for (mut hunter, mut runner, mut blackboard, mut agent, path) in &mut hunters {
        let action = runner.action.clone();
        let running = runner.outcome == ActionOutcome::Running;
        match action.as_deref() {
            Some("chase") if running => {
                agent.speed = hunter.chase_speed;
                agent.destination = player;
            }
            Some(name @ ("investigate" | "move_to_waypoint")) if running => {
                let key = if name == "investigate" { "last_seen" } else { "waypoint" };
                let Some(destination) = blackboard.vec3(key) else {
                    runner.fail();
                    continue;
                };
                agent.speed = if name == "investigate" { hunter.chase_speed } else { hunter.patrol_speed };
                agent.destination = Some(destination);
                if let Some(reached) = arrived(path, destination) {
                    if name == "investigate" {
                        blackboard.remove("last_seen");
                    }
                    if reached { runner.succeed() } else { runner.fail() }
                }
            }
            Some("next_waypoint") if running => {
                if hunter.waypoints.is_empty() {
                    runner.fail();
                    continue;
                }
                let index = hunter.next_waypoint % hunter.waypoints.len();
                blackboard.set("waypoint", hunter.waypoints[index]);
                hunter.next_waypoint = (index + 1) % hunter.waypoints.len();
                runner.succeed();
            }
            // Nessuna azione di movimento (attesa, o azione già conclusa): fermo.
            _ => {
                if agent.destination.is_some() {
                    agent.destination = None;
                }
            }
        }
    }
}

fn reset_hunters(
    _: On<ResetHunters>,
    mut hunters: Query<(
        &mut Hunter,
        &mut Transform,
        &mut BehaviorTreeRunner,
        &mut Blackboard,
        &mut NavAgent,
        Option<&mut CharacterInput>,
    )>,
) {
    for (mut hunter, mut transform, mut runner, mut blackboard, mut agent, input) in &mut hunters {
        hunter.next_waypoint = 0;
        transform.translation = hunter.home;
        runner.reset();
        *blackboard = Blackboard::default();
        agent.destination = None;
        if let Some(mut input) = input {
            *input = CharacterInput::default();
        }
    }
}

/// Il cacciatore con tutto quello che gli serve (corpo, AI, navigazione).
pub fn hunter_bundle(hunter: Hunter) -> impl Bundle {
    use oxide_runtime::physics::{CharacterController, Collider};
    (
        Transform::from_translation(hunter.home),
        CharacterController { push_mass: 40.0, ..default() },
        Collider::Capsule { radius: 0.4, height: 0.9 },
        NavAgent { speed: hunter.patrol_speed, arrive_distance: 0.35, ..default() },
        BehaviorTreeRunner::new("hunter"),
        Saveable::default(),
        // Il ronzio spaziale: lo si sente avvicinarsi (e passare, col doppler).
        crate::sounds::hunter_hum(),
        hunter,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::tests::{app, player_position, run, spawn_box};

    /// Aspetta la prima navmesh (si genera in un thread di lavoro).
    fn wait_navmesh(app: &mut App) {
        for _ in 0..500 {
            run(app, 1, Vec2::ZERO);
            if app.world().resource::<NavMeshStatus>().generation > 0 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("navmesh non generata");
    }

    fn hunter_position(app: &mut App) -> Vec3 {
        app.world_mut().query_filtered::<&Transform, With<Hunter>>().single(app.world()).unwrap().translation
    }

    #[test]
    fn hunter_walks_around_a_wall_to_its_waypoint() {
        let mut app = app();
        // Muro fra il cacciatore e il suo punto di pattuglia.
        spawn_box(&mut app, Vec3::new(0.0, 1.0, -6.0), Vec3::new(8.0, 2.0, 0.5));
        let home = Vec3::new(0.0, 0.45, -9.0);
        let waypoint = Vec3::new(0.0, 0.0, -3.0);
        // Vista zero: qui conta solo la pattuglia.
        app.world_mut().spawn(hunter_bundle(Hunter { home, waypoints: vec![waypoint], sight: 0.0, ..default() }));
        wait_navmesh(&mut app);
        let mut longest = 0;
        let mut reached = false;
        for _ in 0..600 {
            run(&mut app, 1, Vec2::ZERO);
            let path = app.world_mut().query_filtered::<&NavPath, With<Hunter>>().single(app.world()).unwrap();
            longest = longest.max(path.points.len());
            let at = hunter_position(&mut app);
            // Distanza dal muro (x in [-4, 4], z in [-6.25, -5.75]): almeno quasi il raggio.
            let outside = Vec2::new((at.x.abs() - 4.0).max(0.0), ((at.z + 6.0).abs() - 0.25).max(0.0)).length();
            assert!(outside > 0.3, "dentro il muro: {at}");
            if Vec2::new(at.x - waypoint.x, at.z - waypoint.z).length() < 0.6 {
                reached = true;
                break;
            }
        }
        assert!(reached, "non è arrivato: {}", hunter_position(&mut app));
        assert!(longest >= 3, "il percorso deve aggirare il muro ({longest} punti)");
    }

    #[test]
    fn hunter_sees_chases_and_catches_the_player() {
        let mut app = app();
        let home = Vec3::new(5.0, 0.45, 0.0);
        app.world_mut().spawn(hunter_bundle(Hunter { home, waypoints: vec![Vec3::new(9.0, 0.0, 9.0)], ..default() }));
        wait_navmesh(&mut app);
        run(&mut app, 3, Vec2::ZERO);
        let runner = app.world_mut().query::<&BehaviorTreeRunner>().single(app.world()).unwrap().clone();
        assert_eq!(runner.action.as_deref(), Some("chase"), "a 5 m senza ostacoli lo vede");
        let lives = app.world().resource::<MatchState>().lives_left;
        let mut frames = 0;
        while app.world().resource::<MatchState>().lives_left == lives {
            run(&mut app, 1, Vec2::ZERO);
            frames += 1;
            assert!(frames < 200, "non lo prende");
        }
        // Dopo la cattura torna alla tana (e la teletrasportazione tiene).
        run(&mut app, 5, Vec2::ZERO);
        assert!(hunter_position(&mut app).distance(home) < 1.0, "{}", hunter_position(&mut app));
    }

    #[test]
    fn a_pillar_hides_the_player() {
        let mut app = app();
        spawn_box(&mut app, Vec3::new(2.5, 1.0, 0.0), Vec3::new(1.0, 2.0, 1.0));
        app.world_mut().spawn(hunter_bundle(Hunter { home: Vec3::new(5.0, 0.45, 0.0), ..default() }));
        run(&mut app, 3, Vec2::ZERO);
        let blackboard = app.world_mut().query_filtered::<&Blackboard, With<Hunter>>().single(app.world()).unwrap();
        assert!(!blackboard.flag("player_visible"));
    }
}
