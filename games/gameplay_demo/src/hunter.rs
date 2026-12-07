//! Il cacciatore: il comportamento (pattuglia, inseguimento, investigazione e
//! linea di vista con raycast) gira in Tarsia (`Content/ai/hunter.ox`).
//!
//! Questo modulo espone il componente marker/configurazione [`Hunter`], l'evento
//! [`ResetHunters`], il bundle di spawn [`hunter_bundle`] e il ponte sottile verso
//! `NavAgent`, `Collider` e `Blackboard` (usato dall'allarme sonoro in `sounds.rs`).

use std::collections::HashSet;
use std::sync::Arc;

use bevy::prelude::*;
use oxide_runtime::gameplay::prelude::*;
use oxide_runtime::physics::{CharacterInput, Collider, RigidBody};
use oxide_runtime::tarsia_lang::bevy_runtime::{
    TarsiaFieldOverride, TarsiaNativeHooks, TarsiaPlugin, TarsiaRuntime, TarsiaSchedule,
    TarsiaScript,
};
use oxide_runtime::tarsia_lang::vm::Value;

/// Sorgente Tarsia del cacciatore.
pub const HUNTER_OX: &str = include_str!("../Content/ai/hunter.ox");
const HUNTER_SCRIPT_PATH: &str = "ai/hunter.ox";

#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Hunter {
    /// Distanza a cui vede il giocatore (se niente è in mezzo).
    pub sight: f32,
    pub chase_speed: f32,
    pub patrol_speed: f32,
    /// Il giro di pattuglia.
    pub waypoints: Vec<Vec3>,
    /// Dove torna a ogni nuova partita.
    pub home: Vec3,
}

impl Default for Hunter {
    fn default() -> Self {
        Self {
            sight: 7.0,
            chase_speed: 3.3,
            patrol_speed: 2.2,
            waypoints: Vec::new(),
            home: Vec3::ZERO,
        }
    }
}

/// Rimette i cacciatori al punto di partenza (nuova partita).
#[derive(Event, Clone, Debug)]
pub struct ResetHunters;

pub fn plugin(app: &mut App) {
    if !app.is_plugin_added::<TarsiaPlugin>() {
        app.add_plugins(TarsiaPlugin);
    }
    app.add_systems(Startup, load_hunter_script)
        .add_systems(
            FixedUpdate,
            prepare_hunter_tarsia
                .after(TarsiaSchedule::PrepareCvars)
                .before(TarsiaSchedule::StepScripts),
        )
        .add_systems(
            FixedUpdate,
            sync_hunter_after_tarsia
                .after(TarsiaSchedule::StepScripts)
                .before(TarsiaSchedule::SyncColumns),
        )
        .add_observer(reset_hunters);
}

fn load_hunter_script(mut runtime: ResMut<TarsiaRuntime>) {
    if !runtime.units.contains_key("Hunter") {
        if let Err(errs) = runtime.reload_source(HUNTER_SCRIPT_PATH, HUNTER_OX) {
            error!("Errore compilazione {HUNTER_SCRIPT_PATH}: {}", errs.join("; "));
        }
    }
}

fn prepare_hunter_tarsia(
    mut hooks: ResMut<TarsiaNativeHooks>,
    nav_entities: Query<(Entity, Option<&NavPath>), With<NavAgent>>,
    colliders: Query<(Entity, &Transform, Option<&GlobalTransform>, &Collider, Option<&RigidBody>)>,
) {
    let mut ext_nav = HashSet::new();
    let mut ext_status = std::collections::HashMap::new();
    for (e, path) in &nav_entities {
        ext_nav.insert(e);
        if let Some(p) = path {
            let done = matches!(
                p.status,
                NavPathStatus::Arrived | NavPathStatus::Unreachable
            );
            ext_status.insert(e, (done, p.goal.to_array()));
        }
    }
    hooks.external_nav_entities = ext_nav;
    hooks.external_nav_status = ext_status;

    if hooks.raycast_any.is_none() || cfg!(test) {
        let boxes: Vec<(u64, [f32; 3], [f32; 3])> = colliders
            .iter()
            .filter_map(|(e, tf, gt, col, _rb)| {
                let (scale, _, translation) = match gt {
                    Some(g) => g.to_scale_rotation_translation(),
                    None => (tf.scale, tf.rotation, tf.translation),
                };
                let half = match *col {
                    Collider::Cuboid { size } => size * 0.5 * scale.abs(),
                    Collider::Sphere { radius } => Vec3::splat(radius) * scale.abs(),
                    Collider::Capsule { radius, height } | Collider::Cylinder { radius, height } => {
                        Vec3::new(radius, height * 0.5, radius) * scale.abs()
                    }
                    Collider::ConvexFromMesh | Collider::TrimeshFromMesh => return None,
                };
                Some((e.to_bits(), translation.to_array(), half.to_array()))
            })
            .collect();
        let boxes = Arc::new(boxes);
        hooks.raycast_any = Some(Arc::new(move |from, to, ignore| {
            boxes
                .iter()
                .filter(|(eid, _, _)| !ignore.contains(eid))
                .any(|(_, c, h)| segment_hits_aabb(from, to, *c, *h))
        }));
    }
}

fn sync_hunter_after_tarsia(
    mut hooks: ResMut<TarsiaNativeHooks>,
    runtime: Res<TarsiaRuntime>,
    mut hunters: Query<(Entity, &mut NavAgent, Option<&mut Blackboard>), With<Hunter>>,
) {
    for intent in hooks.pending_nav.drain(..) {
        if let Ok((_, mut agent, _)) = hunters.get_mut(intent.entity) {
            agent.speed = intent.speed;
            agent.destination = if intent.arrived {
                None
            } else {
                Some(intent.destination)
            };
        }
    }
    for (entity, _, blackboard) in &mut hunters {
        if let Some(mut bb) = blackboard {
            if let Some(inst) = runtime.instances.get(&entity) {
                let vis = inst
                    .fields
                    .get("player_visible")
                    .is_some_and(Value::as_bool);
                bb.set("player_visible", vis);
            }
        }
    }
}

fn reset_hunters(
    _: On<ResetHunters>,
    mut runtime: ResMut<TarsiaRuntime>,
    mut hunters: Query<(
        Entity,
        &Hunter,
        &mut Transform,
        &mut Blackboard,
        &mut NavAgent,
        Option<&mut CharacterInput>,
    )>,
) {
    for (entity, hunter, mut transform, mut blackboard, mut agent, input) in &mut hunters {
        transform.translation = hunter.home;
        *blackboard = Blackboard::default();
        agent.destination = None;
        if let Some(mut input) = input {
            *input = CharacterInput::default();
        }
        runtime.reset_entity_instance(entity, HUNTER_SCRIPT_PATH, "Hunter");
        if let Some(inst) = runtime.instances.get_mut(&entity) {
            inst.fields.insert("sight".into(), Value::Float(hunter.sight));
            inst.fields.insert("chase_speed".into(), Value::Float(hunter.chase_speed));
            inst.fields.insert("patrol_speed".into(), Value::Float(hunter.patrol_speed));
            inst.fields.insert(
                "waypoints".into(),
                Value::List(
                    hunter
                        .waypoints
                        .iter()
                        .map(|w| Value::Vec3(w.to_array()))
                        .collect(),
                ),
            );
        }
    }
}

/// Il cacciatore con tutto quello che gli serve (corpo, script Tarsia, navigazione).
pub fn hunter_bundle(hunter: Hunter) -> impl Bundle {
    use oxide_runtime::physics::CharacterController;
    let wp_parts: Vec<String> = hunter
        .waypoints
        .iter()
        .map(|w| format!("[{}, {}, {}]", w.x, w.y, w.z))
        .collect();
    let wp_json = format!("[{}]", wp_parts.join(","));
    let script = TarsiaScript {
        script: HUNTER_SCRIPT_PATH.into(),
        component: "Hunter".into(),
        enabled: true,
        overrides: vec![
            TarsiaFieldOverride {
                name: "sight".into(),
                value: hunter.sight.to_string(),
            },
            TarsiaFieldOverride {
                name: "chase_speed".into(),
                value: hunter.chase_speed.to_string(),
            },
            TarsiaFieldOverride {
                name: "patrol_speed".into(),
                value: hunter.patrol_speed.to_string(),
            },
            TarsiaFieldOverride {
                name: "waypoints".into(),
                value: wp_json,
            },
        ],
    };
    (
        Transform::from_translation(hunter.home),
        CharacterController { push_mass: 40.0, ..default() },
        Collider::Capsule { radius: 0.4, height: 0.9 },
        NavAgent { speed: hunter.patrol_speed, arrive_distance: 0.35, ..default() },
        Blackboard::default(),
        script,
        Saveable::default(),
        // Il ronzio spaziale: lo si sente avvicinarsi (e passare, col doppler).
        crate::sounds::hunter_hum(),
        hunter,
    )
}

fn segment_hits_aabb(from: [f32; 3], to: [f32; 3], center: [f32; 3], half: [f32; 3]) -> bool {
    let mut tmin = 0.0f32;
    let mut tmax = 1.0f32;
    for i in 0..3 {
        let d = to[i] - from[i];
        let mn = center[i] - half[i];
        let mx = center[i] + half[i];
        if d.abs() < 1e-6 {
            if from[i] < mn || from[i] > mx {
                return false;
            }
        } else {
            let inv = 1.0 / d;
            let mut t1 = (mn - from[i]) * inv;
            let mut t2 = (mx - from[i]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::tests::{app, run, spawn_box};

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
        app.world_mut()
            .query_filtered::<&Transform, With<Hunter>>()
            .single(app.world())
            .unwrap()
            .translation
    }

    #[test]
    fn hunter_walks_around_a_wall_to_its_waypoint() {
        let mut app = app();
        // Muro fra il cacciatore e il suo punto di pattuglia.
        spawn_box(&mut app, Vec3::new(0.0, 1.0, -6.0), Vec3::new(8.0, 2.0, 0.5));
        let home = Vec3::new(0.0, 0.45, -9.0);
        let waypoint = Vec3::new(0.0, 0.0, -3.0);
        // Vista zero: qui conta solo la pattuglia.
        app.world_mut().spawn(hunter_bundle(Hunter {
            home,
            waypoints: vec![waypoint],
            sight: 0.0,
            ..default()
        }));
        wait_navmesh(&mut app);
        let mut longest = 0;
        let mut reached = false;
        for _ in 0..600 {
            run(&mut app, 1, Vec2::ZERO);
            let path = app
                .world_mut()
                .query_filtered::<&NavPath, With<Hunter>>()
                .single(app.world())
                .unwrap();
            longest = longest.max(path.points.len());
            let at = hunter_position(&mut app);
            // Distanza dal muro (x in [-4, 4], z in [-6.25, -5.75]): almeno quasi il raggio.
            let outside =
                Vec2::new((at.x.abs() - 4.0).max(0.0), ((at.z + 6.0).abs() - 0.25).max(0.0)).length();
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
        let hunter_e = app
            .world_mut()
            .spawn(hunter_bundle(Hunter {
                home,
                waypoints: vec![Vec3::new(9.0, 0.0, 9.0)],
                ..default()
            }))
            .id();
        wait_navmesh(&mut app);
        run(&mut app, 3, Vec2::ZERO);
        {
            let rt = app.world().resource::<TarsiaRuntime>();
            let inst = &rt.instances[&hunter_e];
            assert_eq!(inst.fields["alert"], Value::Bool(true), "a 5 m senza ostacoli lo vede");
            assert_eq!(inst.fields["player_visible"], Value::Bool(true));
        }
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
        app.world_mut().spawn(hunter_bundle(Hunter {
            home: Vec3::new(5.0, 0.45, 0.0),
            ..default()
        }));
        run(&mut app, 3, Vec2::ZERO);
        let blackboard = app
            .world_mut()
            .query_filtered::<&Blackboard, With<Hunter>>()
            .single(app.world())
            .unwrap();
        assert!(!blackboard.flag("player_visible"));
    }
}
