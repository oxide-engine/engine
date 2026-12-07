#![cfg(feature = "bevy")]

use std::time::Duration;

use bevy::prelude::*;
use oxide_tarsia::bevy_runtime::{TarsiaPlugin, TarsiaRuntime, TarsiaScript};
use oxide_tarsia::vm::Value;

#[test]
fn bevy_tarsia_plugin_steps_hot_reloads_and_rewinds() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));

    let script_v1 = r#"
component Ticker {
    ticks: int = 0

    initial state Run {
        loop {
            ticks += 1
            wait tick
        }
    }
}
"#;

    app.world_mut()
        .resource_mut::<TarsiaRuntime>()
        .reload_source("scripts/ticker.ox", script_v1)
        .expect("compila v1");

    let entity = app
        .world_mut()
        .spawn(TarsiaScript {
            script: "scripts/ticker.ox".into(),
            component: "Ticker".into(),
            enabled: true,
        })
        .id();

    // Avanza il tempo fisso di 3 tick (0.25s ciascuno)
    for _ in 0..3 {
        app.world_mut().run_schedule(FixedUpdate);
    }

    {
        let rt = app.world().resource::<TarsiaRuntime>();
        assert_eq!(rt.instances[&entity].fields["ticks"], Value::Int(3));
        assert_eq!(rt.history.len(), 3);
    }

    // Time-travel indietro di 2 tick -> ticks deve tornare a 1!
    {
        let mut rt = app.world_mut().resource_mut::<TarsiaRuntime>();
        assert!(rt.rewind(2));
        assert_eq!(rt.instances[&entity].fields["ticks"], Value::Int(1));
    }

    // Hot-reload v2: preserva il campo `ticks` esistente!
    let script_v2 = r#"
component Ticker {
    ticks: int = 0
    bonus: int = 42

    initial state Run {
        ticks += 10
        wait forever
    }
}
"#;
    app.world_mut()
        .resource_mut::<TarsiaRuntime>()
        .reload_source("scripts/ticker.ox", script_v2)
        .expect("compila v2");

    let rt = app.world().resource::<TarsiaRuntime>();
    assert_eq!(rt.instances[&entity].fields["ticks"], Value::Int(1));
}

#[test]
fn bevy_deterministic_ask_spatial_query_and_transform_work() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.1)));

    let coin_src = r#"
component Coin {
    points: int = 5
    claimed: bool = false

    on Claim() -> int {
        if claimed {
            return 0
        }
        claimed = true
        despawn(self)
        points
    }
}
"#;

    let player_src = r#"
component Hero {
    score: int = 0

    initial state Seek {
        Transform.position += vec3(1.0, 0.0, 0.0)
        for c in entities with Coin within 3.0 of Transform.position {
            let gained = ask Claim() from c
            score += gained
        }
        wait forever
    }
}
"#;

    {
        let mut rt = app.world_mut().resource_mut::<TarsiaRuntime>();
        rt.reload_source("scripts/coin.ox", coin_src).unwrap();
        rt.reload_source("scripts/hero.ox", player_src).unwrap();
    }

    let coin_entity = app
        .world_mut()
        .spawn((
            Transform::from_xyz(2.0, 0.0, 0.0),
            TarsiaScript {
                script: "scripts/coin.ox".into(),
                component: "Coin".into(),
                enabled: true,
            },
        ))
        .id();

    let hero_entity = app
        .world_mut()
        .spawn((
            Transform::from_xyz(0.0, 0.0, 0.0),
            TarsiaScript {
                script: "scripts/hero.ox".into(),
                component: "Hero".into(),
                enabled: true,
            },
        ))
        .id();

    // Tick 1: Hero si sposta a x=1.0 (entro 3.0 da Coin a x=2.0), esegue `ask Claim() from c` e sospende
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(
        app.world().entity(hero_entity).get::<Transform>().unwrap().translation,
        Vec3::new(1.0, 0.0, 0.0)
    );
    // Alla fine del tick 1 (fase 2), Coin ha risposto 5 e ha emesso `despawn(self)` (applicato al tick)
    assert!(app.world().get_entity(coin_entity).is_err());

    // Tick 2: Hero riceve la risposta 5 dell'`ask` e aggiorna `score` a 5!
    app.world_mut().run_schedule(FixedUpdate);
    let rt = app.world().resource::<TarsiaRuntime>();
    assert_eq!(rt.instances[&hero_entity].fields["score"], Value::Int(5));
}

#[test]
fn bevy_multifile_patrol_chase_defer_and_registry() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.5)));

    let signals_src = r#"
pub event Alert(pos: vec3)

pub fn approach(cur: float, goal: float, step: float) -> float {
    if cur + step >= goal {
        return goal
    }
    cur + step
}
"#;

    let beacon_src = r#"
use signals.Alert

component AlarmBeacon {
    triggered: int = 0
    last_x: float = 0.0

    on Alert(pos) {
        triggered += 1
        last_x = pos.x
    }
}
"#;

    let scout_src = r#"
use signals.{Alert, approach}

component Scout {
    speed: float = 2.0
    goal_x: float = 3.0
    alert_sent: bool = false
    cleaned_up: bool = false

    initial state Patrol {
        when Transform.position.x >= 1.0 {
            become Alerted
        }
        defer { cleaned_up = true }

        loop {
            let next_x = approach(Transform.position.x, goal_x, speed * 0.5)
            Transform.position = vec3(next_x, 0.0, 0.0)
            wait tick
        }
    }

    state Alerted {
        for b in entities with AlarmBeacon within 10.0 of Transform.position {
            send Alert(Transform.position) to b
        }
        alert_sent = true
        wait forever
    }
}
"#;

    {
        let mut rt = app.world_mut().resource_mut::<TarsiaRuntime>();
        rt.reload_source("scripts/signals.ox", signals_src).unwrap();
        rt.reload_source("scripts/beacon.ox", beacon_src).unwrap();
        rt.reload_source("scripts/scout.ox", scout_src).unwrap();
        assert!(rt.registry.components.contains_key("Scout"));
        assert!(rt.registry.components.contains_key("AlarmBeacon"));
    }

    let beacon_entity = app
        .world_mut()
        .spawn((
            Transform::from_xyz(4.0, 0.0, 0.0),
            TarsiaScript {
                script: "scripts/beacon.ox".into(),
                component: "AlarmBeacon".into(),
                enabled: true,
            },
        ))
        .id();

    let scout_entity = app
        .world_mut()
        .spawn((
            Transform::from_xyz(0.0, 0.0, 0.0),
            TarsiaScript {
                script: "scripts/scout.ox".into(),
                component: "Scout".into(),
                enabled: true,
            },
        ))
        .id();

    // Tick 1: Patrol sposta Scout da x=0.0 a x=1.0; `when Transform.position.x >= 1.0` scatta -> defer + become Alerted -> send Alert
    app.world_mut().run_schedule(FixedUpdate);
    // Tick 2: assicura il completamento di eventuali transizioni in sospeso
    app.world_mut().run_schedule(FixedUpdate);

    let rt = app.world().resource::<TarsiaRuntime>();
    assert_eq!(
        rt.instances[&scout_entity].fields["cleaned_up"],
        Value::Bool(true)
    );
    assert_eq!(
        rt.instances[&scout_entity].fields["alert_sent"],
        Value::Bool(true)
    );
    assert_eq!(
        rt.instances[&beacon_entity].fields["triggered"],
        Value::Int(1)
    );
    assert_eq!(
        rt.instances[&beacon_entity].fields["last_x"],
        Value::Float(1.0)
    );
}

