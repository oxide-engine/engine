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
