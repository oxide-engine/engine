#![cfg(feature = "bevy")]

use std::time::Duration;

use bevy::prelude::*;
use oxide_cvar::{CvarAppExt, CvarFlags, CvarHelp, CvarSource, cvar_info, set_cvar};
use oxide_tarsia::bevy_runtime::{
    TarsiaCollider, TarsiaFieldOverride, TarsiaPlugin, TarsiaRegistry, TarsiaRuntime, TarsiaScript,
    register_tarsia_cvars,
};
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
            ..default()
        })
        .id();

    // Advances fixed time by 3 ticks (0.25s each)
    for _ in 0..3 {
        app.world_mut().run_schedule(FixedUpdate);
    }

    {
        let rt = app.world().resource::<TarsiaRuntime>();
        assert_eq!(rt.instances[&entity].fields["ticks"], Value::Int(3));
        assert_eq!(rt.history.len(), 3);
    }

    // Time-travel back by 2 ticks -> ticks must go back to 1!
    {
        let mut rt = app.world_mut().resource_mut::<TarsiaRuntime>();
        assert!(rt.rewind(2));
        assert_eq!(rt.instances[&entity].fields["ticks"], Value::Int(1));
    }

    // Hot-reload v2: preserves the existing `ticks` field!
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
                ..default()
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
                ..default()
            },
        ))
        .id();

    // Tick 1: Hero moves to x=1.0 (within 3.0 of Coin at x=2.0), runs `ask Claim() from c` and suspends
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(
        app.world().entity(hero_entity).get::<Transform>().unwrap().translation,
        Vec3::new(1.0, 0.0, 0.0)
    );
    // At the end of tick 1 (phase 2), Coin answered 5 and emitted `despawn(self)` (applied at the tick)
    assert!(app.world().get_entity(coin_entity).is_err());

    // Tick 2: Hero receives the answer 5 of the `ask` and updates `score` to 5!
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
                ..default()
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
                ..default()
            },
        ))
        .id();

    // Tick 1: Patrol moves Scout from x=0.0 to x=1.0; `when Transform.position.x >= 1.0` fires -> defer + become Alerted -> send Alert
    app.world_mut().run_schedule(FixedUpdate);
    // Tick 2: ensures completion of any pending transitions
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

#[derive(Resource, Reflect, Clone)]
#[reflect(Resource)]
struct DemoCvars {
    #[reflect(@CvarFlags::GAMEPLAY, @CvarHelp("Enemy speed scale."))]
    speed_scale: f32,
    #[reflect(@CvarFlags::DEV, @CvarHelp("Secret debug flag."))]
    god_mode: bool,
}

impl Default for DemoCvars {
    fn default() -> Self {
        Self {
            speed_scale: 1.5,
            god_mode: true,
        }
    }
}

#[test]
fn bevy_cvar_integration_respects_budget_time_travel_and_excludes_dev() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.register_cvars::<DemoCvars>("game");
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));

    let info = cvar_info(app.world(), "tarsia.instruction_budget").expect("tarsia.instruction_budget");
    assert_eq!(info.value.as_deref(), Some("10000"));

    set_cvar(app.world_mut(), "game.speed_scale", "2.5", CvarSource::Runtime).unwrap();
    set_cvar(app.world_mut(), "tarsia.time_travel_ticks", "2", CvarSource::Runtime).unwrap();

    let src = r#"
component CvarReader {
    scale: float = 0.0
    dev_flag: bool = true

    initial state Run {
        loop {
            scale = cvar.get("game.speed_scale")
            dev_flag = cvar.get_bool("game.god_mode")
            wait tick
        }
    }
}
"#;
    app.world_mut()
        .resource_mut::<TarsiaRuntime>()
        .reload_source("scripts/cvar_reader.ox", src)
        .unwrap();

    let e = app
        .world_mut()
        .spawn(TarsiaScript {
            script: "scripts/cvar_reader.ox".into(),
            component: "CvarReader".into(),
            ..default()
        })
        .id();

    for _ in 0..4 {
        app.world_mut().run_schedule(FixedUpdate);
    }

    let rt = app.world().resource::<TarsiaRuntime>();
    assert_eq!(rt.instances[&e].fields["scale"], Value::Float(2.5));
    // `DEV` cvar excluded from scripts: `god_mode = true` does not leak!
    assert_eq!(rt.instances[&e].fields["dev_flag"], Value::Bool(false));
    // Time-travel capped by `tarsia.time_travel_ticks = 2`
    assert_eq!(rt.history.len(), 2);
}

#[test]
fn bevy_nav_agent_move_to_physics_raycast_and_dynamic_ecs_columns() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));

    let src = r#"
component Walker requires NavAgent {
    move_speed: float = 1.0
    arrived: bool = false
    blocked_path: bool = false
    clear_path: bool = true

    initial state Go {
        blocked_path = Physics.raycast_any(vec3(0.0, 0.0, 0.0), vec3(4.0, 0.0, 0.0), ignore: [self])
        clear_path = Physics.raycast_any(vec3(0.0, 5.0, 0.0), vec3(4.0, 5.0, 0.0), ignore: [self])
        NavAgent.move_to(vec3(2.0, 0.0, 0.0), speed: move_speed)
        arrived = true
        wait forever
    }
}
"#;
    app.world_mut()
        .resource_mut::<TarsiaRuntime>()
        .reload_source("scripts/walker.ox", src)
        .unwrap();

    // Physical wall at x=2.0
    app.world_mut().spawn((
        Transform::from_xyz(2.0, 0.0, 0.0),
        TarsiaCollider {
            half_extents: Vec3::splat(0.5),
        },
    ));

    // Walker with per-instance override `move_speed = 4.0` (1.0 m/tick at 0.25s -> 2 ticks for x=2.0)
    let walker = app
        .world_mut()
        .spawn((
            Transform::from_xyz(0.0, 0.0, 0.0),
            TarsiaScript {
                script: "scripts/walker.ox".into(),
                component: "Walker".into(),
                overrides: vec![TarsiaFieldOverride {
                    name: "move_speed".into(),
                    value: "4.0".into(),
                }],
                ..default()
            },
        ))
        .id();

    // Tick 1: raycast checks the wall, NavAgent.move_to moves to x=1.0 and suspends (`arrived` still false)
    app.world_mut().run_schedule(FixedUpdate);
    {
        let rt = app.world().resource::<TarsiaRuntime>();
        assert_eq!(rt.instances[&walker].fields["blocked_path"], Value::Bool(true));
        assert_eq!(rt.instances[&walker].fields["clear_path"], Value::Bool(false));
        assert_eq!(rt.instances[&walker].fields["arrived"], Value::Bool(false));
        assert_eq!(
            app.world().entity(walker).get::<Transform>().unwrap().translation,
            Vec3::new(1.0, 0.0, 0.0)
        );
    }

    // Tick 2: NavAgent.move_to reaches x=2.0, resumes and sets `arrived = true`
    app.world_mut().run_schedule(FixedUpdate);
    {
        let rt = app.world().resource::<TarsiaRuntime>();
        assert_eq!(rt.instances[&walker].fields["arrived"], Value::Bool(true));
        // Dynamic ECS column registered with `ComponentDescriptor::new_with_layout` and populated!
        let dyn_col = rt
            .read_dynamic_component(app.world(), walker, "Walker")
            .expect("dynamic ECS column Walker presente");
        assert_eq!(dyn_col.component, "Walker");
        assert!(dyn_col
            .fields
            .iter()
            .any(|(k, v)| k == "arrived" && *v == Value::Bool(true)));
        assert!(dyn_col
            .fields
            .iter()
            .any(|(k, v)| k == "move_speed" && *v == Value::Float(4.0)));
    }
}

#[test]
fn bevy_at_cvar_registers_reads_writes_system_fields() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.1)));

    let src = r#"
system WaveDirector {
    /// Waiting time between waves.
    @cvar("game.waves.rest_time") @unit("s") @range(1.0..60.0)
    rest_time: float = 8.0

    @cvar("game.waves.active")
    active: bool = true

    initial state Wait {
        wait forever
    }
}
"#;
    app.world_mut()
        .resource_mut::<TarsiaRuntime>()
        .reload_source("scripts/director.ox", src)
        .unwrap();
    register_tarsia_cvars(app.world_mut());

    // `@cvar`, `@unit` and `@range` metadata populated in TarsiaRegistry
    {
        let rt = app.world().resource::<TarsiaRuntime>();
        let sys_schema = rt.registry.systems.get("WaveDirector").unwrap();
        let rest_field = sys_schema.fields.iter().find(|f| f.name == "rest_time").unwrap();
        assert_eq!(rest_field.unit.as_deref(), Some("s"));
        assert_eq!(rest_field.range, Some((1.0, 60.0)));
        assert_eq!(rest_field.cvar.as_deref(), Some("game.waves.rest_time"));
    }

    assert_eq!(
        cvar_info(app.world(), "game.waves.rest_time")
            .unwrap()
            .value
            .as_deref(),
        Some("8")
    );
    assert_eq!(
        cvar_info(app.world(), "game.waves.active")
            .unwrap()
            .value
            .as_deref(),
        Some("1")
    );

    // Change through `oxide_cvar` -> applied on `FixedFirst` / fixed tick on `system_instances`
    set_cvar(
        app.world_mut(),
        "game.waves.rest_time",
        "12.5",
        CvarSource::Runtime,
    )
    .unwrap();
    app.world_mut().run_schedule(FixedFirst);
    app.world_mut().run_schedule(FixedUpdate);

    let rt = app.world().resource::<TarsiaRuntime>();
    assert_eq!(
        rt.system_instances["WaveDirector"].fields["rest_time"],
        Value::Float(12.5)
    );
    assert_eq!(
        cvar_info(app.world(), "game.waves.rest_time")
            .unwrap()
            .value
            .as_deref(),
        Some("12.5")
    );
}

#[test]
fn bevy_system_director_runs_states_tick_spawns_and_rewinds() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));

    let src = r#"
component Marker {
    score: int = 0
}

system Director {
    ticks: int = 0
    spawned: int = 0

    initial state Intro {
        spawn Marker { Transform.position: vec3(3.0, 0.0, 0.0), score: 7 }
        spawned += 1
        wait tick
        become Active
    }

    state Active {
        wait forever
    }

    on tick(dt) {
        ticks += 1
    }
}
"#;
    app.world_mut()
        .resource_mut::<TarsiaRuntime>()
        .reload_source("scripts/director.ox", src)
        .unwrap();

    // Tick 1: Intro -> spawns Marker at x=3.0 + tick handler brings ticks=1
    app.world_mut().run_schedule(FixedUpdate);
    // Tick 2: transition Active + ticks=2; Marker exists with override `score=7`
    app.world_mut().run_schedule(FixedUpdate);
    // Tick 3: ticks=3
    app.world_mut().run_schedule(FixedUpdate);

    {
        let rt = app.world().resource::<TarsiaRuntime>();
        let sys = &rt.system_instances["Director"];
        assert_eq!(sys.fields["spawned"], Value::Int(1));
        assert_eq!(sys.fields["ticks"], Value::Int(3));
        assert_eq!(rt.instances.len(), 1);
        let (_, marker_inst) = rt.instances.iter().next().unwrap();
        assert_eq!(marker_inst.fields["score"], Value::Int(7));
    }

    // Check TarsiaRegistry sync
    assert!(app.world().resource::<TarsiaRegistry>().systems.contains_key("Director"));

    // Time-travel back by 2 ticks -> the system's `ticks` goes back to 1
    {
        let mut rt = app.world_mut().resource_mut::<TarsiaRuntime>();
        assert!(rt.rewind(2));
        assert_eq!(rt.system_instances["Director"].fields["ticks"], Value::Int(1));
    }
}




/// The components between the braces are on the new entity, with their values.
#[test]
fn spawn_puts_components_on_the_entity() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));
    let source = r#"
component Spark {
    life: Duration = 1s
    owner: entity? = none
}
system Director {
    initial state Intro {
        let first = spawn { Transform(position: vec3(3.0, 0.0, 1.0), scale: vec3(2.0, 2.0, 2.0)), Spark(life: 0.5s) }
        spawn Spark { Transform.position: vec3(4.0, 0.0, 0.0), Spark.owner: first }
        wait forever
    }
}
"#;
    app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("scripts/sparks.ox", source).unwrap();
    for _ in 0..3 {
        app.world_mut().run_schedule(FixedUpdate);
    }
    let mut sparks: Vec<(Entity, Transform)> = app.world_mut().query_filtered::<(Entity, &Transform), With<TarsiaScript>>().iter(app.world()).map(|(e, t)| (e, *t)).collect();
    sparks.sort_by(|a, b| a.1.translation.x.total_cmp(&b.1.translation.x));
    let [(first, at), (second, other)] = sparks[..] else { panic!("{sparks:?}") };
    assert_eq!((at.translation, at.scale, other.translation), (Vec3::new(3.0, 0.0, 1.0), Vec3::splat(2.0), Vec3::new(4.0, 0.0, 0.0)));
    let runtime = app.world().resource::<TarsiaRuntime>();
    assert_eq!(runtime.instances[&first].fields["life"], Value::Duration(0.5));
    assert_eq!(runtime.instances[&second].fields["owner"], Value::Entity(first.to_bits()));
}

/// The loading screen of `docs/shader-preparation.md`: the level opens once, when the shaders are ready.
#[test]
fn a_loading_level_waits_for_the_shaders() {
    use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));
    let (ready, opened) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Vec::new())));
    let mut hooks = app.world_mut().get_resource_or_init::<oxide_tarsia::bevy_runtime::TarsiaNativeHooks>();
    let is_ready = ready.clone();
    hooks.natives.insert("shaders".into(), Arc::new(move |name: &str, _: &[Value]| (name == "shaders.ready").then(|| Value::Bool(is_ready.load(Ordering::Relaxed)))));
    let levels = opened.clone();
    hooks.natives.insert("level".into(), Arc::new(move |_: &str, args: &[Value]| {
        levels.lock().unwrap().push(args[0].clone());
        Some(Value::Void)
    }));
    let source = r#"
system OpenWhenReady {
    initial state Loading {
        when shaders.ready() {
            become Opening
        }
    }
    state Opening {
        level.open("levels/main.scn.ron")
        wait forever
    }
}
"#;
    app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("scripts/loading.ox", source).unwrap();
    for _ in 0..3 {
        app.world_mut().run_schedule(FixedUpdate);
    }
    assert!(opened.lock().unwrap().is_empty());
    ready.store(true, Ordering::Relaxed);
    for _ in 0..3 {
        app.world_mut().run_schedule(FixedUpdate);
    }
    assert_eq!(*opened.lock().unwrap(), [Value::String("levels/main.scn.ron".into())]);
}

/// A reload gives running instances the new default of a field they never
/// changed, keeps the fields the game changed and drops removed ones.
#[test]
fn reload_updates_untouched_defaults_and_keeps_changed_fields() {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));
    let v1 = r#"
component Beacon {
    every: Duration = 1s
    pings: int = 0
    old: int = 5

    initial state On {
        loop {
            pings += 1
            wait tick
        }
    }
}

component Other {
    unrelated: int = 9

    initial state Idle {
        wait forever
    }
}
"#;
    app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("beacon.ox", v1).expect("v1 compiles");
    // No component named: the first one of the script runs.
    let entity = app.world_mut().spawn(TarsiaScript { script: "/beacon.ox".into(), ..default() }).id();
    app.world_mut().run_schedule(FixedUpdate);
    app.world_mut().run_schedule(FixedUpdate);

    let v2 = v1.replace("every: Duration = 1s", "every: Duration = 2s").replace("    old: int = 5\n", "");
    app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("beacon.ox", &v2).expect("v2 compiles");

    let runtime = app.world().resource::<TarsiaRuntime>();
    let fields = &runtime.instances[&entity].fields;
    assert_eq!(fields["every"], Value::Duration(2.0));
    assert_eq!(fields["pings"], Value::Int(2));
    assert!(!fields.contains_key("old"));
    assert!(!fields.contains_key("unrelated"));
    assert_eq!(runtime.components_of("beacon.ox"), ["Beacon", "Other"]);
}

#[test]
fn log_prints_values_as_text() {
    assert_eq!(Value::String("hello!".into()).to_string(), "hello!");
    assert_eq!(Value::Float(2.5).to_string(), "2.5");
    assert_eq!(Value::Duration(2.0).to_string(), "2s");
    assert_eq!(Value::Vec3([1.0, 0.5, 0.0]).to_string(), "(1, 0.5, 0)");
    assert_eq!(Value::List(vec![Value::Int(1), Value::Bool(true)]).to_string(), "[1, true]");
}

/// A packaged game has the bytecode and no sources: a script with no component
/// named still runs its first one, whatever the file is called.
#[test]
fn a_packaged_script_runs_its_first_component() {
    let source = "component Zeta {\n    n: int = 0\n    initial state On {\n        loop {\n            n += 1\n            wait tick\n        }\n    }\n}\ncomponent Alpha {\n    m: int = 0\n}\nsystem Rules {\n    k: int = 0\n}\n";
    let mut project = oxide_tarsia::project::TarsiaProject::new();
    project.add_or_update("scripts/riser.ox", source);
    let build = project.check_and_compile(&oxide_tarsia::types::WorldSchema::default());
    assert!(build.diagnostics.is_empty(), "{:?}", build.diagnostics);
    let packed = build.bytecode.to_oxbc_bytes().unwrap();

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));
    app.world_mut().resource_mut::<TarsiaRuntime>().load_oxbc_bytes(&packed).unwrap();
    let entity = app.world_mut().spawn(TarsiaScript { script: "scripts/riser.ox".into(), ..default() }).id();
    for _ in 0..3 {
        app.world_mut().run_schedule(FixedUpdate);
    }
    let runtime = app.world().resource::<TarsiaRuntime>();
    assert_eq!(runtime.components_of("scripts/riser.ox"), ["Zeta", "Alpha"]);
    assert_eq!(runtime.instances[&entity].fields["n"], Value::Int(3));
}

/// An app with one source and a script per component named, at the given place.
fn app_with(source: &str, scripts: &[(&str, Vec3)]) -> (App, Vec<Entity>) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TarsiaPlugin));
    app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.1)));
    app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("scripts/all.ox", source).unwrap();
    let entities = scripts
        .iter()
        .map(|(component, place)| {
            let script = TarsiaScript { script: "scripts/all.ox".into(), component: (*component).into(), ..default() };
            app.world_mut().spawn((Transform::from_translation(*place), script)).id()
        })
        .collect();
    (app, entities)
}

fn field(app: &App, entity: Entity, name: &str) -> Value {
    app.world().resource::<TarsiaRuntime>().instances[&entity].fields[name].clone()
}

#[test]
fn a_gate_reads_the_plates() {
    let source = r#"
component Plate {
    down: bool = false
    after: int = 1
    ticks: int = 0
    on tick(dt) { ticks += 1 if ticks >= after { down = true } }
}
component Gate {
    open: bool = false
    on tick(dt) {
        open = true
        for plate in entities with Plate { if not plate.Plate.down { open = false } }
    }
}
"#;
    let (mut app, entities) = app_with(source, &[("Gate", Vec3::ZERO), ("Plate", Vec3::X), ("Plate", Vec3::Y)]);
    app.world_mut().get_mut::<TarsiaScript>(entities[2]).unwrap().overrides =
        vec![TarsiaFieldOverride { name: "after".into(), value: "3".into() }];
    let mut opened = Vec::new();
    for _ in 0..5 {
        app.world_mut().run_schedule(FixedUpdate);
        opened.push(field(&app, entities[0], "open") == Value::Bool(true));
    }
    // The second plate goes down in the third tick: the gate sees it at the start of the next one.
    assert_eq!(opened, [false, false, false, true, true]);
}

#[test]
fn an_axis_of_the_transform_is_written() {
    let source = "component Lift { initial state Run { Transform.position.z = 5.0 Transform.position.x += 1.0 self.Transform.scale.y = 2.0 wait forever } }";
    let (mut app, entities) = app_with(source, &[("Lift", Vec3::new(1.0, 2.0, 3.0))]);
    app.world_mut().run_schedule(FixedUpdate);
    let transform = app.world().get::<Transform>(entities[0]).unwrap();
    assert_eq!(transform.translation, Vec3::new(2.0, 2.0, 5.0));
    assert_eq!(transform.scale, Vec3::new(1.0, 2.0, 1.0));
}

#[test]
fn an_event_moves_its_entity_and_sends_others() {
    let source = r#"
component Door {
    initial state Run { wait 0.05s send Open() to self wait forever }
    on Open() { Transform.position += vec3(0.0, 0.0, 2.0) send Opened(Transform.position.z) }
}
component Bell {
    height: float = 0.0
    on Opened(z: float) { height = z }
}
"#;
    let (mut app, entities) = app_with(source, &[("Door", Vec3::ZERO), ("Bell", Vec3::ZERO)]);
    for _ in 0..4 {
        app.world_mut().run_schedule(FixedUpdate);
    }
    assert_eq!(app.world().get::<Transform>(entities[0]).unwrap().translation, Vec3::new(0.0, 0.0, 2.0));
    assert_eq!(field(&app, entities[1], "height"), Value::Float(2.0));
}

#[test]
fn spawn_gives_the_entity_it_makes() {
    let source = r#"
component Coin { points: int = 5 }
component Purse {
    initial state Run {
        let coin = spawn Coin { points: 7 }
        wait 0.35s
        despawn(coin)
        wait forever
    }
}
"#;
    let (mut app, _) = app_with(source, &[("Purse", Vec3::ZERO)]);
    let coins = |app: &mut App| {
        let mut query = app.world_mut().query::<&TarsiaScript>();
        query.iter(app.world()).filter(|script| script.component == "Coin").count()
    };
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(coins(&mut app), 1);
    for _ in 0..6 {
        app.world_mut().run_schedule(FixedUpdate);
    }
    assert_eq!(coins(&mut app), 0);
}

#[test]
fn a_shuffle_changes_at_every_play_and_not_when_time_goes_back() {
    let source = "component Deck { cards: [int] = [] initial state Run { cards = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12].shuffled() wait forever } }";
    let (mut app, entities) = app_with(source, &[("Deck", Vec3::ZERO)]);
    let mut orders = std::collections::HashSet::new();
    for _ in 0..4 {
        app.world_mut().run_schedule(FixedUpdate);
        let Value::List(mut cards) = field(&app, entities[0], "cards") else { panic!("not a list") };
        orders.insert(format!("{cards:?}"));
        cards.sort_by_key(Value::as_i64);
        assert_eq!(cards, (1..=12).map(Value::Int).collect::<Vec<_>>());
        app.world_mut().resource_mut::<TarsiaRuntime>().restart();
    }
    assert!(orders.len() > 1);
}

/// Saving a script while it waits: with more or fewer registers than before it read
/// one that was not there and the game closed (#124).
#[test]
fn a_script_saved_in_the_middle_of_a_wait_starts_again() {
    let short = "component Lamp {\n    hits: int = 0\n    initial state On {\n        hits += 1\n        wait 10s\n        hits += 100\n    }\n}\nsystem Rules {\n    turns: int = 0\n    initial state Go {\n        turns += 1\n        wait 10s\n        turns += 100\n    }\n}\n";
    // Many values alive at once: more registers, and other instructions before the wait.
    let sum = (0..40).map(|n| format!("        let v{n} = hits + {n}\n")).collect::<String>();
    let total = (0..40).map(|n| format!("v{n}")).collect::<Vec<_>>().join(" + ");
    let long = short.replace("        hits += 1\n", &format!("{sum}        hits += 1\n        let total = {total}\n        hits = total - total + hits\n"));
    for (first, second) in [(short.to_owned(), long.clone()), (long, short.to_owned())] {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TarsiaPlugin));
        app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));
        app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("lamp.ox", &first).expect("compiles");
        let entity = app.world_mut().spawn(TarsiaScript { script: "lamp.ox".into(), ..default() }).id();
        let hits = |app: &App| app.world().resource::<TarsiaRuntime>().instances[&entity].fields["hits"].clone();
        for _ in 0..3 {
            app.world_mut().run_schedule(FixedUpdate);
        }
        assert_eq!(hits(&app), Value::Int(1));

        // The same code again: it goes on waiting.
        app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("lamp.ox", &first).expect("compiles");
        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(hits(&app), Value::Int(1));

        // Other code: the state starts again, with the values it had.
        app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("lamp.ox", &second).expect("compiles");
        for _ in 0..3 {
            app.world_mut().run_schedule(FixedUpdate);
        }
        assert_eq!(hits(&app), Value::Int(2));
        let runtime = app.world().resource::<TarsiaRuntime>();
        assert_eq!(runtime.system_instances["Rules"].fields["turns"], Value::Int(1), "its code did not change");
        assert!(runtime.last_errors.is_empty(), "{:?}", runtime.last_errors);
    }
}

/// New code starts again the state the script is in, not the whole script; the first one
/// when that state is gone or needs what `become` gave it.
#[test]
fn new_code_starts_again_only_the_state_in_course() {
    let code = "component Door {\n    opened: int = 0\n    asked: int = 0\n    initial state Closed {\n        asked += 1\n        wait tick\n        become Open\n    }\n    state Open {\n        opened += 1\n        wait 10s\n        become Closed\n    }\n}\n";
    let fields_after = |second: &str| {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, TarsiaPlugin));
        app.insert_resource(Time::<Fixed>::from_duration(Duration::from_secs_f32(0.25)));
        app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("door.ox", code).expect("compiles");
        let entity = app.world_mut().spawn(TarsiaScript { script: "door.ox".into(), ..default() }).id();
        for _ in 0..4 {
            app.world_mut().run_schedule(FixedUpdate);
        }
        app.world_mut().resource_mut::<TarsiaRuntime>().reload_source("door.ox", second).expect("compiles");
        app.world_mut().run_schedule(FixedUpdate);
        let fields = &app.world().resource::<TarsiaRuntime>().instances[&entity].fields;
        (fields["asked"].clone(), fields["opened"].clone())
    };
    assert_eq!(fields_after(code), (Value::Int(1), Value::Int(1)), "nothing changed");
    assert_eq!(fields_after(&code.replace("wait 10s", "wait 20s")), (Value::Int(1), Value::Int(2)));
    assert_eq!(fields_after(&code.replace("Open", "Ajar")), (Value::Int(2), Value::Int(1)));
}
