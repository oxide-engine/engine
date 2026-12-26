//! Scripts that spawn actors, run with the runtime's own systems.

use super::*;
use crate::actors::instance::{changed, objects};
use crate::actors::{ActorAppExt, ActorInfo, ActorPart, ActorState, changes};
use bevy::ecs::system::IntoSystem;
use oxide_tarsia::bevy_runtime::{TarsiaActors, TarsiaPlugin, load_script};
use std::sync::Arc;

#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
struct Vitals {
    current: f32,
    armor: Option<u32>,
    kind: Kind,
    color: Color,
    enemy: Option<Entity>,
    tags: Vec<String>,
    inner: Inner,
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
struct Inner {
    depth: i32,
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default)]
enum Kind {
    #[default]
    Small,
    Boss,
}

/// A component that no actor has.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
struct Burning {
    seconds: std::time::Duration,
    at: Vec3,
}

const ORC: &str = "enemies/orc.oxactor";
const CAMP: &str = "places/camp.oxactor";

/// An orc with a script and a sword in its hand, twice as big as it was made.
const ORC_TEXT: &str = r#"(resources: {}, entities: {
    1: (components: {
        "bevy_ecs::name::Name": "Orc",
        "bevy_transform::components::transform::Transform": (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (2.0, 2.0, 2.0)),
        "oxide_runtime::tarsia_actors::tests::Vitals": (current: 10.0, armor: Some(1), kind: Small, color: LinearRgba((red: 0.0, green: 1.0, blue: 0.0, alpha: 1.0)), enemy: None, tags: ["orc"], inner: (depth: 1)),
        "oxide_tarsia::bevy_runtime::TarsiaScript": (script: "ai/orc.ox", component: "Orc", enabled: true, overrides: [(name: "speed", value: "4")]),
    }),
    2: (components: {
        "bevy_ecs::name::Name": "Sword",
        "bevy_transform::components::transform::Transform": (translation: (0.0, 0.5, 1.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
        "bevy_ecs::hierarchy::ChildOf": (1),
        "oxide_runtime::actors::ActorObject": (id: 7),
    }),
})"#;

/// A camp with an orc in it.
const CAMP_TEXT: &str = r#"(resources: {}, entities: {
    1: (components: {
        "bevy_ecs::name::Name": "Camp",
        "bevy_transform::components::transform::Transform": (translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
    }),
    2: (components: {
        "bevy_ecs::name::Name": "Guard",
        "bevy_transform::components::transform::Transform": (translation: (3.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
        "bevy_ecs::hierarchy::ChildOf": (1),
        "oxide_runtime::actors::ActorObject": (id: 5),
        "oxide_runtime::actors::Actor": (actor: "enemies/orc.oxactor", changes: []),
    }),
})"#;

const ORC_SCRIPT: &str = r#"
component Orc {
    speed: float = 1.0
    target: entity? = none
    route: [vec3] = []
    friend: actor = ""
    private anger: int = 0
    initial state Idle { wait forever }
}
"#;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, TransformPlugin));
    app.insert_resource(Time::<Fixed>::from_seconds(0.25));
    app.register_type::<Name>().register_type::<Visibility>().register_type::<Vitals>().register_type::<Kind>().register_type::<Burning>();
    crate::actors::plugin(&mut app);
    app.insert_resource(TarsiaActors(Arc::new(EngineActors))).add_plugins(TarsiaPlugin);
    app.add_actor(ActorInfo::new("Enemies/Turret").description("Shoots."), |root| {
        root.insert(Vitals { current: 3.0, ..default() });
    });
    let mut library = app.world_mut().resource_mut::<ActorLibrary>();
    library.add_text(ORC, ORC_TEXT);
    library.add_text(CAMP, CAMP_TEXT);
    load_script(app.world_mut(), "ai/orc.ox", ORC_SCRIPT).unwrap();
    app
}

/// Runs a script on an entity until it has spawned what it wants; `made` holds the last one.
fn run(app: &mut App, body: &str) -> Entity {
    let world = app.world_mut();
    let source = format!(
        "component Spawner {{ made: entity? = none kind: actor = \"\" initial state S {{ {body} wait forever }} }}"
    );
    load_script(world, "spawner.ox", &source).unwrap_or_else(|errors| panic!("{body}: {errors:?}"));
    let spawner = world.spawn((TarsiaScript { script: "spawner.ox".into(), ..default() }, Transform::from_xyz(1.0, 0.0, 0.0))).id();
    world.run_schedule(FixedUpdate);
    spawner
}

fn made(world: &World, spawner: Entity) -> Entity {
    match world.resource::<TarsiaRuntime>().instances[&spawner].fields["made"] {
        Value::Entity(bits) => Entity::from_bits(bits),
        ref other => panic!("{other:?}"),
    }
}

fn errors(world: &World) -> Vec<String> {
    world.resource::<TarsiaRuntime>().last_errors.iter().map(|(_, error)| error.clone()).collect()
}

fn field(world: &World, entity: Entity, name: &str) -> Value {
    world.resource::<TarsiaRuntime>().instances[&entity].fields[name].clone()
}

#[test]
fn a_script_spawns_an_actor_by_name_with_its_objects() {
    let mut app = app();
    let spawner = run(&mut app, "made = spawn Orc { position: Transform.position, speed: 3 }");
    let world = app.world_mut();
    assert_eq!(errors(world), Vec::<String>::new());
    let orc = made(world, spawner);
    // Whole at the end of the step that asked for it, before any other system runs.
    assert_eq!(world.get::<ActorState>(orc).unwrap().actor, ORC);
    assert_eq!(world.get::<Name>(orc).unwrap().as_str(), "Orc");
    let place = world.get::<Transform>(orc).unwrap();
    assert_eq!((place.translation, place.scale), (Vec3::X, Vec3::splat(2.0)), "the scale is the actor's");
    let sword = objects(world, orc)["7"];
    assert_eq!(world.get::<ChildOf>(sword).unwrap().parent(), orc);

    world.run_schedule(FixedUpdate);
    assert_eq!(field(world, orc, "speed"), Value::Float(3.0));
    // Only what was given is its own.
    let own = changes(world, orc);
    assert_eq!(own.len(), 1, "{own:?}");
    assert_eq!(own[0].field, ".overrides{speed}");

    // It follows its actor for the rest.
    changed(world, ORC, Some(ORC_TEXT.replace("current: 10.0", "current: 20.0").replace("\"4\"", "\"8\"")));
    assert_eq!(world.get::<Vitals>(orc).unwrap().current, 20.0);
    assert_eq!(world.get::<TarsiaScript>(orc).unwrap().overrides[0].value, "3");
}

#[test]
fn a_script_spawns_an_actor_by_path_and_by_value() {
    let mut app = app();
    let spawner = run(&mut app, "made = spawn \"enemies/orc.oxactor\" { scale: vec3(1.0, 1.0, 1.0) }");
    let orc = made(app.world(), spawner);
    assert_eq!(app.world().get::<Transform>(orc).unwrap().scale, Vec3::ONE, "asked for, so not the actor's");
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(field(app.world(), orc, "speed"), Value::Float(4.0), "as in the actor");

    // From a field chosen in Details, and by the name that the script makes up.
    let world = app.world_mut();
    let overrides = vec![TarsiaFieldOverride { name: "kind".into(), value: "Enemies/Turret".into() }];
    let chooser = world.spawn(TarsiaScript { script: "spawner.ox".into(), overrides, ..default() }).id();
    load_script(world, "spawner.ox", "component Spawner { made: entity? = none kind: actor = \"\" initial state S { made = spawn (kind) wait forever } }").unwrap();
    world.run_schedule(FixedUpdate);
    let turret = made(world, chooser);
    assert_eq!(world.get::<Vitals>(turret).unwrap().current, 3.0);
    let spawner = run(&mut app, "made = spawn (\"Turr\" + \"et\")");
    let turret = made(app.world(), spawner);
    assert_eq!(app.world().get::<ActorState>(turret).unwrap().actor, "Enemies/Turret");
}

#[test]
fn values_without_a_text_reach_the_script() {
    let mut app = app();
    let spawner = run(&mut app, "made = spawn Orc { target: self, route: [vec3(1.0, 2.0, 3.0)], friend: \"Enemies/Turret\" }");
    app.world_mut().run_schedule(FixedUpdate);
    let orc = made(app.world(), spawner);
    assert_eq!(errors(app.world()), Vec::<String>::new());
    assert_eq!(field(app.world(), orc, "target"), Value::Entity(spawner.to_bits()));
    assert_eq!(field(app.world(), orc, "route"), Value::List(vec![Value::Vec3([1.0, 2.0, 3.0])]));
    assert_eq!(field(app.world(), orc, "friend"), Value::String("Enemies/Turret".into()));
}

#[test]
fn a_script_writes_the_rust_components_of_the_root() {
    let mut app = app();
    let body = r#"made = spawn Orc {
        Vitals.current: 5, Vitals.armor: 7, Vitals.kind: "Boss", Vitals.enemy: self, Vitals.tags: ["a", "b"], Vitals.inner.depth: 4,
        Burning.seconds: 2s, Burning.at: vec3(1.0, 2.0, 3.0)
    }"#;
    let spawner = run(&mut app, body);
    let world = app.world_mut();
    assert_eq!(errors(world), Vec::<String>::new());
    let orc = made(world, spawner);
    let health = world.get::<Vitals>(orc).unwrap();
    assert_eq!((health.current, health.armor, &health.kind, health.enemy), (5.0, Some(7), &Kind::Boss, Some(spawner)));
    assert_eq!((health.tags.clone(), health.inner.depth), (vec!["a".to_owned(), "b".to_owned()], 4));
    assert_eq!(health.color, Color::LinearRgba(LinearRgba::GREEN), "as in the actor");
    assert_eq!(*world.get::<Burning>(orc).unwrap(), Burning { seconds: std::time::Duration::from_secs(2), at: Vec3::new(1.0, 2.0, 3.0) });
}

#[test]
fn an_actor_inside_another_comes_with_it() {
    let mut app = app();
    let spawner = run(&mut app, "made = spawn Camp { position: vec3(0.0, 5.0, 0.0) }");
    app.world_mut().run_schedule(FixedUpdate);
    let world = app.world();
    let camp = made(world, spawner);
    let guard = objects(world, camp)["5"];
    assert_eq!(world.get::<ActorPart>(guard).unwrap().instance, camp);
    assert_eq!(world.get::<Actor>(guard).unwrap().actor, ORC);
    assert_eq!(world.get::<Transform>(guard).unwrap().translation.x, 3.0);
    assert!(objects(world, camp).contains_key("5/7"), "with its sword");
    assert_eq!(field(world, guard, "speed"), Value::Float(4.0), "and its script runs");
}

#[test]
fn what_is_wrong_is_said_and_leaves_nothing_behind() {
    let mut app = app();
    let world = app.world_mut();
    // Known when it is compiled.
    let refused = |world: &mut World, body: &str| {
        load_script(world, "spawner.ox", &format!("component Spawner {{ initial state S {{ {body} wait forever }} }}")).unwrap_err()
    };
    assert_eq!(refused(world, "spawn Goblin"), ["[T0235] There is no actor `Goblin`"]);
    assert_eq!(refused(world, "spawn Orc { sped: 1.0 }"), ["[T0231] `orc` has no field `sped`"]);
    assert_eq!(refused(world, "spawn Orc { Vitals.current: \"a lot\" }"), ["[T0229] `current` of `Vitals` is `float`, found `string`"]);
    assert_eq!(refused(world, "spawn Turret { Vitals.max: 1.0 }"), ["[T0231] `Vitals` has no field `max`"]);

    assert_eq!(refused(world, "spawn (\"Orc\") { Helth.current: 1.0 }"), ["[T0231] There is no component `Helth`"]);

    // Known only while it runs.
    let spawner = run(&mut app, "made = spawn (\"Gob\" + \"lin\")");
    assert_eq!(errors(app.world()), ["Spawner: `spawn Goblin`: there is no actor `Goblin`"]);
    let goblin = made(app.world(), spawner);
    assert!(app.world().get_entity(goblin).is_err());
    run(&mut app, "spawn (kind)");
    assert!(errors(app.world()).contains(&"Spawner: `spawn (…)`: no actor is chosen".to_owned()));

    // What can be written is. Only of the last one: a script loaded again runs in all.
    let before = app.world_mut().query_filtered::<Entity, With<TarsiaScript>>().iter(app.world()).collect::<Vec<_>>();
    before.into_iter().for_each(|entity| assert!(app.world_mut().despawn(entity)));
    let spawner = run(&mut app, "made = spawn (\"Orc\") { speed: true, sped: 1.0, anger: 2, Vitals.kind: \"Huge\", Vitals.current: 6.0 }");
    let found = errors(app.world());
    let of_orc: Vec<&str> = found.iter().filter_map(|error| error.strip_prefix("Spawner: `spawn Orc`: ")).collect();
    assert_eq!(
        of_orc,
        [
            "`speed` is `float`: it cannot be of type `bool`",
            "it has no field `sped`",
            "it has no field `anger`",
            "`Vitals.kind` is `Kind`: it cannot be \"Huge\"",
        ]
    );
    let orc = made(app.world(), spawner);
    assert_eq!(app.world().get::<Vitals>(orc).unwrap().current, 6.0);
}

#[test]
fn spawn_puts_rust_components_on_a_new_entity() {
    let mut app = app();
    let spawner = run(&mut app, "made = spawn { Transform(position: vec3(0.0, 0.0, 9.0)), Vitals(current: 2.5), Orc(speed: 6.0) }");
    assert_eq!(errors(app.world()), Vec::<String>::new());
    app.world_mut().run_schedule(FixedUpdate);
    let world = app.world();
    let entity = made(world, spawner);
    assert_eq!(world.get::<Transform>(entity).unwrap().translation.z, 9.0);
    assert_eq!(*world.get::<Vitals>(entity).unwrap(), Vitals { current: 2.5, ..default() });
    assert_eq!(field(world, entity, "speed"), Value::Float(6.0));
    assert!(world.get::<Actor>(entity).is_none());
}

/// A field that a script writes on an actor is checked again when the actor changes.
#[test]
fn scripts_are_checked_again_when_their_actors_change() {
    let mut app = app();
    run(&mut app, "made = spawn Orc { speed: 3.0 }");
    let world = app.world_mut();
    assert!(oxide_tarsia::bevy_runtime::actors_changed(world).is_none(), "nothing changed");
    changed(world, ORC, Some(ORC_TEXT.replace("ai/orc.ox", "").replace("component: \"Orc\"", "component: \"Spawner\"")));
    let errors = oxide_tarsia::bevy_runtime::actors_changed(world).unwrap().unwrap_err();
    assert_eq!(errors, ["[T0231] `orc` has no field `speed`"]);
}

#[test]
fn loading_the_scripts_has_no_conflicts() {
    IntoSystem::into_system(|world: &mut World| crate::tarsia::follow_actors(world)).initialize(&mut World::new());
    // Without scripts, or without actors in them, there is nothing to ask the game.
    crate::tarsia::follow_actors(&mut World::new());
}
