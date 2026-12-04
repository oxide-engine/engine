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
