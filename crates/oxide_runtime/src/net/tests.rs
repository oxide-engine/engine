//! A server and its clients with a level made of actors, over the network of this machine.

use super::*;
use crate::actors::WorldActorExt;
use bevy::time::TimeUpdateStrategy;
use oxide_gameplay::mechanisms::DoorState;
use oxide_physics::Velocity;
use std::time::Duration;

const LEVEL: &str = "levels/test.scn.ron";

#[cfg(feature = "tarsia")]
const WATCHER: &str = "
component Watcher {
    players: int = 0
    nearest: entity? = none
    private steps: int = 0
    on tick(dt) {
        steps = steps + 1
        players = count(Player)
        nearest = find_nearest(Player)
        Transform.position = Transform.position + vec3(0.0, 0.01, 0.0)
        if steps == 5 {
            spawn Spark { life: 7 }
        }
        if steps == 200 {
            controls.player(false)
        }
    }
}
component Spark {
    life: int = 1
}
";

/// A component of the game.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
struct Standing {
    #[entities]
    on: Option<Entity>,
    points: u32,
    /// When somebody touched it.
    touched: Step,
}

fn app() -> App {
    let mut app = crate::actors::tests::app();
    app.share::<Standing>();
    app.add_plugins((bevy::state::app::StatesPlugin, bevy::input::InputPlugin, oxide_physics::OxidePhysicsPlugin))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 64.0)))
        .insert_resource(GameMode { start_in_menu: false, lives: 0, respawn_delay_secs: 0.2, ..default() })
        .init_resource::<CurrentLevel>()
        .add_plugins(oxide_gameplay::OxideGameplayPlugin)
        .add_plugins(NetGluePlugin { launch: default(), title: format!("Oxide Net Tests {}", std::process::id()) })
        .insert_resource(WhoIAm::default());
    #[cfg(feature = "tarsia")]
    {
        app.add_plugins(crate::tarsia::TarsiaGluePlugin);
        oxide_tarsia::bevy_runtime::load_script(app.world_mut(), "watcher.ox", WATCHER).unwrap();
    }
    #[cfg(feature = "animation")]
    app.register_type::<oxide_animation::Animator>().register_type::<oxide_animation::CharacterAnimation>();
    app.finish();
    app.cleanup();
    app
}

/// The text of a level: a floor, a crate, a door, a platform, coins, and a start whose
/// actor everybody gets. It is one file: whoever opens it finds the same objects.
fn level() -> String {
    static LEVEL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LEVEL.get_or_init(new_level).clone()
}

fn new_level() -> String {
    let mut app = app();
    let world = app.world_mut();
    world.spawn((Name::new("Floor"), RigidBody::Static, Collider::Cuboid { size: Vec3::new(80.0, 80.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5), Visibility::default()));
    world.spawn((Name::new("Crate"), RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(-6.0, 0.0, 0.5), Visibility::default()));
    world.spawn((PlayerStart { actor: "Third Person Player".to_owned(), ..default() }, Name::new("Start"), Transform::from_xyz(0.0, 0.0, 0.92)));
    for (name, actor, at) in [("Door", "Door", Vec3::new(4.0, 0.0, 0.0)), ("Lift", "Moving Platform", Vec3::new(0.0, 12.0, 0.0)), ("Near Coin", "Pickup", Vec3::new(-2.5, 0.0, 0.0)), ("Far Coin", "Pickup", Vec3::new(20.0, 20.0, 0.0))] {
        let entity = world.spawn_actor(actor, Transform::from_translation(at)).unwrap();
        world.entity_mut(entity).insert(Name::new(name));
    }
    #[cfg(feature = "tarsia")]
    world.spawn((
        Name::new("Watcher"),
        oxide_tarsia::bevy_runtime::TarsiaScript { script: "watcher.ox".to_owned(), component: "Watcher".to_owned(), enabled: true, overrides: Vec::new() },
        Transform::from_xyz(5.0, -8.0, 0.0),
        Visibility::default(),
    ));
    crate::scene::serialize(world).unwrap().0
}

struct Match {
    server: App,
    clients: Vec<App>,
    file: PathBuf,
    /// Makes one more machine.
    machine: fn() -> App,
}

impl Drop for Match {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

impl Match {
    fn new() -> Self {
        Self::in_level(level())
    }

    fn in_level(level: String) -> Self {
        Self::with(level, app)
    }

    /// In the two kilometres of [`large_world`].
    fn in_a_large_world() -> Self {
        Self::with(large_world(), app_for_large_worlds)
    }

    fn with(level: String, machine: fn() -> App) -> Self {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!("oxide-net-{}-{count}.scn.ron", std::process::id()));
        std::fs::write(&file, level).unwrap();
        let mut server = machine();
        open(server.world_mut(), &file);
        server.world_mut().write_message(SessionRequest::Host(HostOptions { port: 0, this_machine_only: true, ..default() }));
        for _ in 0..10 {
            server.update();
        }
        Self { server, clients: Vec::new(), file, machine }
    }

    fn join(&mut self) {
        self.join_as(WhoIAm::default());
    }

    fn join_as(&mut self, who: WhoIAm) {
        let port = self.server.world().resource::<Session>().port;
        let mut client = (self.machine)();
        client.insert_resource(who);
        client.world_mut().write_message(SessionRequest::Join(JoinOptions { address: format!("127.0.0.1:{port}"), ..default() }));
        self.clients.push(client);
        for _ in 0..300 {
            self.run(1);
            let client = self.clients.last_mut().unwrap();
            if my_pawn(client).is_some() {
                self.run(40);
                return;
            }
        }
        panic!("nobody joined: {:?}", self.clients.last().unwrap().world().resource::<Session>());
    }

    fn run(&mut self, frames: usize) {
        for _ in 0..frames {
            self.server.update();
            for client in &mut self.clients {
                client.update();
            }
        }
    }
}

/// As Play in the editor does with several players.
fn open(world: &mut World, file: &Path) {
    let text = std::fs::read_to_string(file).unwrap();
    crate::scene::replace_scene(world, &text, LEVEL).unwrap();
    world.resource_mut::<CurrentLevel>().changed_to(Some(LEVEL.to_owned()));
    world.insert_resource(PlayedLevel { level: LEVEL.to_owned(), file: file.to_owned() });
}

fn my_pawn(app: &mut App) -> Option<Entity> {
    app.world_mut().query_filtered::<&Controls, With<LocalPlayer>>().iter(app.world()).next()?.pawn()
}

fn named(app: &mut App, name: &str) -> Vec<Entity> {
    app.world_mut().query::<(Entity, &Name)>().iter(app.world()).filter(|(_, n)| n.as_str() == name).map(|(entity, _)| entity).collect()
}

fn the(app: &mut App, name: &str) -> Entity {
    let found = named(app, name);
    assert_eq!(found.len(), 1, "{name}: {found:?}");
    found[0]
}

fn place(app: &App, entity: Entity) -> Transform {
    *app.world().get::<Transform>(entity).unwrap()
}

/// How many entities there are of the level and of the players: the same on every machine.
fn census(app: &mut App) -> (usize, usize, usize) {
    let count = |app: &mut App| app.world_mut().query_filtered::<(), (With<Transform>, Without<EditorOnly>)>().iter(app.world()).count();
    let actors = app.world_mut().query::<&Actor>().iter(app.world()).count();
    let players = app.world_mut().query::<&PlayerState>().iter(app.world()).count();
    (count(app), actors, players)
}

#[test]
fn a_level_of_actors_is_the_same_for_everybody() {
    let mut all = Match::new();
    all.join();
    all.join();
    let truth = census(&mut all.server);
    assert_eq!(truth.2, 3);
    for index in 0..2 {
        assert_eq!(census(&mut all.clients[index]), truth, "nothing twice and nothing missing");
        let client = &mut all.clients[index];
        let mine = my_pawn(client).unwrap();
        // The whole actor, from our own files.
        assert!(client.world().get::<ThirdPersonController>(mine).is_some() && client.world().get::<Children>(mine).is_some());
        assert_eq!(client.world_mut().query_filtered::<(), With<ThirdPersonController>>().iter(client.world()).count(), 3);
    }
}

/// The level has one character, changed there: everybody gets it as it is in the level, not
/// as its actor is, nor as the first player has it by now.
#[test]
fn everybody_has_the_character_of_the_level() {
    let mut app = app();
    let world = app.world_mut();
    let floor = world.spawn((Name::new("Floor"), RigidBody::Static, Collider::Cuboid { size: Vec3::new(80.0, 80.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5), Visibility::default())).id();
    let hero = world.spawn_actor("Third Person Player", Transform::from_xyz(0.0, 0.0, 0.92)).unwrap();
    let usual = world.get::<ThirdPersonController>(hero).unwrap().clone();
    let run = usual.run_speed + 1.5;
    world.get_mut::<ThirdPersonController>(hero).unwrap().run_speed = run;
    world.entity_mut(hero).insert((Name::new("Hero"), Standing { on: Some(floor), points: 7, ..default() }));
    let level = crate::scene::serialize(world).unwrap().0;

    let mut all = Match::in_level(level);
    let first = my_pawn(&mut all.server).unwrap();
    all.server.world_mut().get_mut::<ThirdPersonController>(first).unwrap().run_speed = 1.0;
    all.server.world_mut().get_mut::<Standing>(first).unwrap().points = 0;
    all.join();
    all.join();
    let floor = the(&mut all.server, "Floor");
    for (_, controls) in all.server.world_mut().query::<(&PlayerState, &Controls)>().iter(all.server.world()).filter(|(_, controls)| controls.pawn() != Some(first)) {
        let pawn = all.server.world().entity(controls.pawn().unwrap());
        assert_eq!(pawn.get::<ThirdPersonController>().unwrap().run_speed, run);
        assert_eq!(pawn.get::<Standing>(), Some(&Standing { on: Some(floor), points: 7, ..default() }));
        assert_eq!(pawn.get::<Name>().unwrap().as_str(), "Hero");
    }
    for client in &mut all.clients {
        let floor = the(client, "Floor");
        let mine = my_pawn(client).unwrap();
        let mine = client.world().entity(mine);
        assert_eq!(mine.get::<ThirdPersonController>().unwrap().run_speed, run);
        assert_eq!(mine.get::<ThirdPersonController>().unwrap().walk_speed, usual.walk_speed);
        assert_eq!(mine.get::<Standing>(), Some(&Standing { on: Some(floor), points: 7, ..default() }));
    }
}

#[test]
fn doors_platforms_and_coins() {
    let mut all = Match::new();
    all.join();
    // The platform is a function of the step: at the same step it is in the same place.
    all.run(150);
    let (lift, copy) = (the(&mut all.server, "Lift"), the(&mut all.clients[0], "Lift"));
    let mut was = std::collections::HashMap::new();
    let mut compared = 0;
    for _ in 0..60 {
        all.run(1);
        // A client is ahead of the server.
        was.insert(all.clients[0].world().resource::<Step>().0, place(&all.clients[0], copy).translation);
        let there = place(&all.server, lift).translation;
        if let Some(here) = was.get(&all.server.world().resource::<Step>().0) {
            assert!(here.distance(there) < 1e-3, "{here} {there}");
            compared += 1;
        }
    }
    assert!(compared > 40, "{compared}");

    // The server's player walks to the door: it opens for everybody.
    let pawn = my_pawn(&mut all.server).unwrap();
    all.server.world_mut().get_mut::<Transform>(pawn).unwrap().translation = Vec3::new(3.0, 0.0, 0.92);
    all.run(90);
    let opening = |app: &mut App| {
        let door = the(app, "Door");
        *app.world().get::<DoorState>(door).unwrap()
    };
    let truth = opening(&mut all.server);
    assert_eq!(opening(&mut all.clients[0]), truth);
    let leaf = the(&mut all.clients[0], "Leaf");
    assert!(place(&all.clients[0], leaf).rotation.angle_between(Quat::IDENTITY) > 1.0, "the leaf turned");

    // It takes the coin: gone for everybody, and one more in its inventory.
    all.server.world_mut().get_mut::<Transform>(pawn).unwrap().translation = Vec3::new(-2.5, 0.0, 0.92);
    all.run(30);
    let coin = the(&mut all.clients[0], "Near Coin");
    assert_eq!(all.clients[0].world().get::<Visibility>(coin), Some(&Visibility::Hidden));
    let inventories: Vec<f32> = all.clients[0].world_mut().query::<&Inventory>().iter(all.clients[0].world()).map(|inventory| inventory.amount("coin")).collect();
    assert_eq!(inventories.iter().sum::<f32>(), 1.0);
}

/// Scripts run on the server; the others see their fields, where they go and what they
/// make, without a word about the network in them.
#[cfg(feature = "tarsia")]
#[test]
fn scripts_run_on_the_server() {
    use oxide_tarsia::bevy_runtime::TarsiaRuntime;
    use oxide_tarsia::vm::Value;
    let mut all = Match::new();
    all.join();
    let field = |app: &App, entity: Entity, name: &str| app.world().resource::<TarsiaRuntime>().instances[&entity].fields[name].clone();
    let (watcher, copy) = (the(&mut all.server, "Watcher"), the(&mut all.clients[0], "Watcher"));
    assert_eq!(field(&all.server, watcher, "players"), Value::Int(2), "Player is whoever is moved by a player");
    assert_eq!(field(&all.clients[0], copy, "players"), Value::Int(2));
    assert_eq!(field(&all.clients[0], copy, "steps"), Value::Int(0), "the script does not run here, and what is private stays there");

    // An entity in a field is the same object, not the same number.
    let pawn = my_pawn(&mut all.clients[0]).unwrap();
    let mine = *all.clients[0].world().get::<ObjectId>(pawn).unwrap();
    let there = all.server.world_mut().query::<(Entity, &ObjectId)>().iter(all.server.world()).find(|(_, id)| **id == mine).unwrap().0;
    all.server.world_mut().get_mut::<Transform>(there).unwrap().translation = place(&all.server, watcher).translation + Vec3::new(1.0, 0.0, 0.92);
    all.run(30);
    assert_eq!(field(&all.server, watcher, "nearest"), Value::Entity(there.to_bits()));
    assert_eq!(field(&all.clients[0], copy, "nearest"), Value::Entity(pawn.to_bits()));

    // Where it goes, and what it makes.
    assert!(place(&all.server, watcher).translation.y > -7.5);
    assert!(place(&all.clients[0], copy).translation.distance(place(&all.server, watcher).translation) < 0.2);
    let spark = the(&mut all.clients[0], "Spark");
    assert_eq!(field(&all.clients[0], spark, "life"), Value::Int(7));

    // What it asks of the controls and of the camera happens to everybody.
    all.run(200);
    assert!(!all.server.world().resource::<PlayerControls>().enabled);
    assert!(!all.clients[0].world().resource::<PlayerControls>().enabled);

    // Who leaves goes on alone: the scripts run there from the start.
    all.clients[0].world_mut().write_message(SessionRequest::Leave);
    all.run(20);
    let steps = field(&all.clients[0], copy, "steps");
    assert!(matches!(steps, Value::Int(1..=20)), "{steps:?}");
}

/// A world that two people built, closed and opened again on another day.
#[test]
fn a_world_that_lasts() {
    use oxide_gameplay::save::{apply, capture};
    let bea = || WhoIAm { name: "Bea".to_owned(), identity: 77 };
    let ada = || WhoIAm { name: "Ada".to_owned(), identity: 11 };
    let mut first = Match::new();
    first.server.insert_resource(ada());
    first.join_as(bea());

    // The host builds: a door of its own, a crate, a coin that is taken away; the crate of
    // the level is pushed aside.
    let world = first.server.world_mut();
    let door = world.spawn_actor("Door", Transform::from_xyz(-20.0, 5.0, 0.0)).unwrap();
    world.entity_mut(door).insert(Name::new("My Door"));
    let chest = world.spawn((Name::new("Chest"), RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(-20.0, -5.0, 0.5), Visibility::default())).id();
    let crate_ = the(&mut first.server, "Crate");
    first.server.world_mut().get_mut::<Transform>(crate_).unwrap().translation = Vec3::new(-9.0, 3.0, 0.5);
    let far = the(&mut first.server, "Far Coin");
    first.server.world_mut().entity_mut(far).despawn();
    first.run(20);
    // A piece of the door is broken.
    let leaf = first.server.world_mut().query::<(Entity, &ActorPart, &Name)>().iter(first.server.world()).find(|(_, part, name)| part.instance == door && name.as_str() == "Leaf").unwrap().0;
    first.server.world_mut().entity_mut(leaf).despawn();
    // Bea takes the coin that is near and goes somewhere.
    let pawn = my_pawn(&mut first.clients[0]).unwrap();
    let hers = *first.clients[0].world().get::<ObjectId>(pawn).unwrap();
    let there = first.server.world_mut().query::<(Entity, &ObjectId)>().iter(first.server.world()).find(|(_, id)| **id == hers).unwrap().0;
    first.server.world_mut().get_mut::<Transform>(there).unwrap().translation = Vec3::new(-2.5, 0.0, 0.92);
    first.run(30);
    first.server.world_mut().get_mut::<Transform>(there).unwrap().translation = Vec3::new(-14.0, 14.0, 0.92);
    let mine = my_pawn(&mut first.server).unwrap();
    first.server.world_mut().get_mut::<Transform>(mine).unwrap().translation = Vec3::new(9.0, -9.0, 0.92);
    first.run(40);
    let was = census(&mut first.server);
    let chest_at = place(&first.server, chest).translation;

    let file = capture(first.server.world_mut(), "island", "Day 1");
    assert_eq!(file.level, LEVEL);
    assert_eq!(file.players.len(), 2, "{:?}", file.players.keys());
    // Written and read, as a file does.
    let file: oxide_gameplay::save::SaveFile = serde_json::from_str(&serde_json::to_string(&file).unwrap()).unwrap();
    // The floor, the lift and what nobody touched are in the level.
    let names: Vec<_> = file.entities.iter().filter_map(|entity| entity.components.get("bevy_ecs::name::Name")).collect();
    assert!(!names.iter().any(|name| *name == "Floor"), "{names:?}");
    drop(first);

    // Another day: the program starts again, at another step. Ada is alone at first.
    let mut again = Match::new();
    again.server.insert_resource(ada());
    again.run(500);
    let report = apply(again.server.world_mut(), &file).unwrap();
    assert!(report.skipped.is_empty(), "{report:?}");
    again.run(10);
    let check = |app: &mut App, step: &str| {
        assert!(named(app, "Far Coin").is_empty(), "{step}: it was taken away");
        let my_door = the(app, "My Door");
        assert!(place(app, my_door).translation.distance(Vec3::new(-20.0, 5.0, 0.0)) < 0.01, "{step}");
        assert!(app.world().get::<oxide_gameplay::mechanisms::Door>(my_door).is_some(), "{step}: a whole door");
        let leaves = app.world_mut().query::<(&ActorPart, &Name)>().iter(app.world()).filter(|(part, name)| part.instance == my_door && name.as_str() == "Leaf").count();
        assert_eq!(leaves, 0, "{step}: its leaf is still broken");
        let (chest, crate_) = (the(app, "Chest"), the(app, "Crate"));
        assert!(place(app, chest).translation.distance(chest_at) < 0.05, "{step}");
        assert!(app.world().get::<Collider>(chest).is_some(), "{step}");
        assert!(place(app, crate_).translation.distance(Vec3::new(-9.0, 3.0, 0.5)) < 0.05, "{step}");
    };
    check(&mut again.server, "the host");
    let mine = my_pawn(&mut again.server).unwrap();
    assert!(place(&again.server, mine).translation.distance(Vec3::new(9.0, -9.0, 0.92)) < 0.1, "{}", place(&again.server, mine).translation);

    // Bea comes back: where she was, with her coin. The one near the start is hers.
    again.join_as(bea());
    check(&mut again.clients[0], "Bea");
    let pawn = my_pawn(&mut again.clients[0]).unwrap();
    assert!(place(&again.clients[0], pawn).translation.distance(Vec3::new(-14.0, 14.0, 0.92)) < 0.1, "{}", place(&again.clients[0], pawn).translation);
    assert_eq!(again.clients[0].world().get::<Inventory>(pawn).map(|inventory| inventory.amount("coin")), Some(1.0));
    let coin = the(&mut again.clients[0], "Near Coin");
    assert_eq!(again.clients[0].world().get::<Visibility>(coin), Some(&Visibility::Hidden));
    assert_eq!(census(&mut again.server), was, "nothing twice and nothing missing");
    assert_eq!(census(&mut again.clients[0]), was);

    // Saved again it is the same world.
    let second = capture(again.server.world_mut(), "island", "Day 1");
    let ids = |file: &oxide_gameplay::save::SaveFile| file.entities.iter().map(|entity| entity.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&second), ids(&file));

    // Who leaves is still in the world, and finds their things.
    again.clients[0].world_mut().write_message(SessionRequest::Leave);
    again.run(30);
    again.clients.clear();
    assert!(capture(again.server.world_mut(), "island", "").players.contains_key("000000000000004d"));
    again.join_as(bea());
    let pawn = my_pawn(&mut again.clients[0]).unwrap();
    assert!(place(&again.clients[0], pawn).translation.distance(Vec3::new(-14.0, 14.0, 0.92)) < 0.1);
}

/// *Continue* in the main menu: the match goes on, and who plays has their character.
#[test]
fn a_world_opened_from_the_menu() {
    use oxide_gameplay::save::{apply, capture};
    let mut first = Match::new();
    let mine = my_pawn(&mut first.server).unwrap();
    first.server.world_mut().get_mut::<Transform>(mine).unwrap().translation = Vec3::new(9.0, -9.0, 0.92);
    first.run(10);
    let file = capture(first.server.world_mut(), "a", "");
    let mut again = app();
    again.insert_resource(GameMode { start_in_menu: true, ..again.world().resource::<GameMode>().clone() });
    // The level is opened by the save, from the file that Play wrote.
    again.world_mut().insert_resource(PlayedLevel { level: LEVEL.to_owned(), file: first.file.clone() });
    for _ in 0..10 {
        again.update();
    }
    assert!(my_pawn(&mut again).is_none(), "in the menu there is nobody");
    apply(again.world_mut(), &file).unwrap();
    for _ in 0..20 {
        again.update();
    }
    assert_eq!(*again.world().resource::<State<GameState>>().get(), GameState::Playing);
    let mine = my_pawn(&mut again).expect("a character");
    assert!(place(&again, mine).translation.distance(Vec3::new(9.0, -9.0, 0.92)) < 0.1, "{}", place(&again, mine).translation);
}

/// A script goes on from where it was, in the middle of a wait.
#[cfg(feature = "tarsia")]
#[test]
fn scripts_in_a_saved_world() {
    use oxide_gameplay::save::{apply, capture};
    use oxide_tarsia::bevy_runtime::TarsiaRuntime;
    use oxide_tarsia::vm::Value;
    let field = |app: &mut App, name: &str| {
        let watcher = the(app, "Watcher");
        app.world().resource::<TarsiaRuntime>().instances[&watcher].fields[name].clone()
    };
    let mut first = Match::new();
    first.run(60);
    let Value::Int(steps) = field(&mut first.server, "steps") else { panic!() };
    assert!(steps > 40);
    let file = capture(first.server.world_mut(), "a", "");
    let mut again = Match::new();
    apply(again.server.world_mut(), &file).unwrap();
    assert_eq!(field(&mut again.server, "steps"), Value::Int(steps), "what is private too");
    again.run(5);
    let nearest = field(&mut again.server, "nearest");
    assert_eq!(nearest, Value::Entity(my_pawn(&mut again.server).unwrap().to_bits()));
    assert_eq!(named(&mut again.server, "Spark").len(), 1, "the one it made, and not another");
}

/// What the match took away and what it made are right also for who comes later.
#[test]
fn who_comes_later_finds_what_happened() {
    let mut all = Match::new();
    let gone = the(&mut all.server, "Far Coin");
    all.server.world_mut().despawn(gone);
    let crate_ = the(&mut all.server, "Crate");
    all.server.world_mut().entity_mut(crate_).insert(Velocity { linear: Vec3::new(0.0, 5.0, 3.0), angular: Vec3::new(1.0, 0.0, 2.0) });
    let made = all.server.world_mut().spawn_actor("Jump Pad", Transform::from_xyz(7.0, 7.0, 0.0).with_scale(Vec3::splat(2.0))).unwrap();
    all.server.world_mut().get_mut::<JumpPad>(made).unwrap().height = 9.0;
    all.run(150);
    all.join();
    all.run(20);
    let client = &mut all.clients[0];
    assert_eq!(named(client, "Far Coin"), []);
    let copy = the(client, "Crate");
    let truth = place(&all.server, crate_);
    let copy = place(&all.clients[0], copy);
    assert!(truth.translation.y > 1.0 && copy.translation.distance(truth.translation) < 0.01, "{copy:?} {truth:?}");
    let pads: Vec<(f32, Transform)> = all.clients[0].world_mut().query::<(&JumpPad, &Transform)>().iter(all.clients[0].world()).map(|(pad, at)| (pad.height, *at)).collect();
    assert_eq!(pads.len(), 1);
    assert_eq!(pads[0].0, 9.0);
    assert!(pads[0].1.translation.distance(Vec3::new(7.0, 7.0, 0.0)) < 0.01 && pads[0].1.scale == Vec3::splat(2.0), "{:?}", pads[0].1);
    assert_eq!(census(&mut all.clients[0]), census(&mut all.server));
    // And while they are there.
    let near = the(&mut all.server, "Near Coin");
    all.server.world_mut().despawn(near);
    all.server.world_mut().despawn(made);
    all.run(10);
    assert_eq!(named(&mut all.clients[0], "Near Coin").len(), 0);
    assert_eq!(census(&mut all.clients[0]), census(&mut all.server));
}

/// The server opens the level again: everybody is in the new one, with what is in it.
#[test]
fn another_level() {
    let mut all = Match::new();
    all.join();
    let crate_ = the(&mut all.server, "Crate");
    all.server.world_mut().despawn(crate_);
    all.run(10);
    assert_eq!(named(&mut all.clients[0], "Crate").len(), 0);
    let file = all.file.clone();
    open(all.server.world_mut(), &file);
    all.server.world_mut().write_message(GameFlow::StartMatch);
    all.run(120);
    assert_eq!(all.clients[0].world().resource::<Session>().state, SessionState::Playing);
    assert_eq!(named(&mut all.clients[0], "Crate").len(), 1);
    assert_eq!(census(&mut all.clients[0]), census(&mut all.server));
    assert!(my_pawn(&mut all.clients[0]).is_some());
}

/// A server of a game with a menu plays without anybody at it, one match after the other.
#[test]
fn a_dedicated_server_begins_by_itself() {
    let mut app = app();
    app.insert_resource(GameMode { start_in_menu: true, ..default() }).add_systems(Update, begin_by_itself);
    let matches = |app: &App| (*app.world().resource::<State<GameState>>().get(), app.world().resource::<MatchState>().match_index);
    for _ in 0..10 {
        app.update();
    }
    assert_eq!(matches(&app), (GameState::Playing, 1));
    app.world_mut().write_message(GameFlow::End { result: MatchResult::Won, reason: String::new() });
    for _ in 0..64 * 10 {
        app.update();
    }
    assert_eq!(matches(&app), (GameState::MatchOver, 1));
    for _ in 0..64 * 6 {
        app.update();
    }
    assert_eq!(matches(&app), (GameState::Playing, 2));
}

#[test]
fn a_server_cannot_name_any_file() {
    let level = |path: &str, file: Option<&str>| MatchLevel { path: path.to_owned(), generation: 1, file: file.map(str::to_owned) };
    assert!(may_open(&level("levels/main.scn.ron", None), "10.0.0.1"));
    assert!(may_open(&level("", None), "10.0.0.1"));
    for path in ["../secret.scn.ron", "C:/x.scn.ron", "//evil/share/x.scn.ron", "\\\\evil\\share\\x.scn.ron", "levels/../../x"] {
        assert!(!may_open(&level(path, None), "10.0.0.1"), "{path}");
    }
    assert!(!may_open(&level("a", Some("C:/x.scn.ron")), "10.0.0.1"));
    assert!(may_open(&level("a", Some("C:/x.scn.ron")), "127.0.0.1:7777"));
}

#[test]
fn the_same_person_every_time() {
    let folder = std::env::temp_dir().join(format!("oxide-who-{}", std::process::id()));
    let first = who_i_am(&folder, &default());
    assert_eq!(who_i_am(&folder, &default()).identity, first.identity);
    let second = who_i_am(&folder, &LaunchArgs { player: 2, player_name: Some("Ada".to_owned()), ..default() });
    assert!(second.identity != first.identity && second.name == "Ada");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn systems_have_no_access_conflicts() {
    fn initializes<M>(system: impl IntoSystem<(), (), M>) {
        IntoSystem::into_system(system).initialize(&mut World::new());
    }
    initializes(begin_by_itself);
    initializes(name_objects);
    initializes(follow_level);
}

fn app_for_large_worlds() -> App {
    let mut app = app();
    crate::mosaic::plugin(&mut app);
    app
}

/// Two kilometres of road: at both ends a door, a crate, a coin and a script.
fn large_world() -> String {
    large_world_with(|_| ())
}

fn large_world_with(more: impl Fn(&mut World)) -> String {
    let mut app = app_for_large_worlds();
    let world = app.world_mut();
    world.spawn((Name::new("World"), Transform::default(), crate::mosaic::LargeWorld::default()));
    world.spawn((PlayerStart { actor: "Third Person Player".to_owned(), ..default() }, Name::new("Start"), Transform::from_xyz(0.0, 0.0, 0.92)));
    for i in -2..52 {
        let slab = Collider::Cuboid { size: Vec3::new(40.0, 60.0, 1.0) };
        world.spawn((Name::new(format!("Slab {i}")), RigidBody::Static, slab, Transform::from_xyz(i as f32 * 40.0, 0.0, -0.5), Visibility::default()));
    }
    for (place, x) in [("Near", 0.0), ("Far", 2000.0)] {
        let door = world.spawn_actor("Door", Transform::from_xyz(x + 4.0, 0.0, 0.0)).unwrap();
        world.entity_mut(door).insert(Name::new(format!("{place} Door")));
        let coin = world.spawn_actor("Pickup", Transform::from_xyz(x - 2.5, 0.0, 0.0)).unwrap();
        world.entity_mut(coin).insert(Name::new(format!("{place} Coin")));
        world.spawn((Name::new(format!("{place} Crate")), RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(x - 6.0, 6.0, 0.5), Visibility::default()));
        world.spawn((Name::new(format!("{place} Statue")), Standing::default(), Transform::from_xyz(x + 8.0, 8.0, 0.0), Visibility::default()));
        #[cfg(feature = "tarsia")]
        world.spawn((
            Name::new(format!("{place} Watcher")),
            oxide_tarsia::bevy_runtime::TarsiaScript { script: "watcher.ox".to_owned(), component: "Watcher".to_owned(), enabled: true, overrides: Vec::new() },
            Transform::from_xyz(x + 5.0, -8.0, 0.0),
            Visibility::default(),
        ));
    }
    more(world);
    crate::scene::serialize(world).unwrap().0
}

/// The game, alone, in a large world.
fn alone_in(level: &str, file: &Path) -> App {
    std::fs::write(file, level).unwrap();
    let mut app = app_for_large_worlds();
    open(app.world_mut(), file);
    wait_for(&mut app, |app| my_pawn(app).is_some());
    app
}

/// Until something is true, whatever the other threads take.
fn wait_for(app: &mut App, is_so: impl Fn(&mut App) -> bool) {
    let begun = std::time::Instant::now();
    while !is_so(app) {
        assert!(begun.elapsed() < Duration::from_secs(30), "it never happens");
        app.update();
        std::thread::yield_now();
    }
}

/// The player goes there, and what is there arrives.
fn go(app: &mut App, x: f32) {
    let mine = my_pawn(app).unwrap();
    app.world_mut().get_mut::<Transform>(mine).unwrap().translation = Vec3::new(x, -12.0, 0.92);
    let mut waited = 0;
    wait_for(app, |app| {
        let place = if x < 1000.0 { ("Near Statue", "Far Statue") } else { ("Far Statue", "Near Statue") };
        named(app, place.0).len() == 1 && named(app, place.1).is_empty()
    });
    while waited < 20 {
        app.update();
        waited += 1;
    }
}

/// What the player did at a place is still so when they come back, and when they open the world
/// that they saved from the other end of it.
#[test]
fn a_large_world_remembers() {
    use oxide_gameplay::save::{LeftBehind, SaveFile, apply, capture};
    let level = large_world();
    let file = std::env::temp_dir().join(format!("oxide-large-{}.scn.ron", std::process::id()));
    let mut app = alone_in(&level, &file);
    wait_for(&mut app, |app| named(app, "Near Statue").len() == 1);
    assert!(named(&mut app, "Far Door").is_empty());

    // The player opens the door by standing there, pushes the crate a cell away, breaks the
    // coin, and writes who is there on the statue.
    let mine = my_pawn(&mut app).unwrap();
    app.world_mut().get_mut::<Transform>(mine).unwrap().translation = Vec3::new(4.0, 0.6, 0.92);
    for _ in 0..60 {
        app.update();
    }
    let door = the(&mut app, "Near Door");
    let open = *app.world().get::<DoorState>(door).unwrap();
    assert_ne!(open, DoorState::default());
    let (crate_, coin, statue) = (the(&mut app, "Near Crate"), the(&mut app, "Near Coin"), the(&mut app, "Near Statue"));
    app.world_mut().get_mut::<Transform>(crate_).unwrap().translation = Vec3::new(-70.0, 6.0, 0.5);
    app.world_mut().entity_mut(coin).despawn();
    // With its pieces.
    let gone = app.world().resource::<GoneObjects>().objects.clone();
    app.world_mut().entity_mut(statue).insert(Standing { on: Some(door), points: 7, ..default() });
    #[cfg(feature = "tarsia")]
    let steps = |app: &mut App| {
        let watcher = the(app, "Near Watcher");
        match app.world().resource::<oxide_tarsia::bevy_runtime::TarsiaRuntime>().instances[&watcher].fields["steps"] {
            oxide_tarsia::vm::Value::Int(steps) => steps,
            _ => panic!("no steps"),
        }
    };
    #[cfg(feature = "tarsia")]
    let had = steps(&mut app);

    go(&mut app, 2000.0);
    assert!(named(&mut app, "Near Door").is_empty() && named(&mut app, "Near Crate").is_empty());
    assert_eq!(app.world().resource::<GoneObjects>().objects, gone, "only the coin was taken away");
    assert!(!app.world().resource::<LeftBehind>().is_empty());
    let saved = capture(app.world_mut(), "island", "");
    let saved: SaveFile = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();

    let check = |app: &mut App, when: &str| {
        let (door, crate_, statue) = (the(app, "Near Door"), the(app, "Near Crate"), the(app, "Near Statue"));
        assert!(named(app, "Near Coin").is_empty(), "{when}: it was taken away");
        assert_ne!(*app.world().get::<DoorState>(door).unwrap(), DoorState::default(), "{when}: it was opened");
        assert!(place(app, crate_).translation.distance(Vec3::new(-70.0, 6.0, 0.5)) < 0.05, "{when}: {}", place(app, crate_).translation);
        let standing = app.world().get::<Standing>(statue).unwrap();
        assert_eq!((standing.on, standing.points), (Some(door), 7), "{when}");
        #[cfg(feature = "tarsia")]
        assert!(steps(app) >= had, "{when}: the script goes on from where it was, {} and not {had}", steps(app));
        assert_eq!(app.world().resource::<GoneObjects>().objects, gone, "{when}");
        // Nothing is there twice.
        for name in ["Near Door", "Near Crate", "Near Statue", "Slab 0"] {
            assert_eq!(named(app, name).len(), 1, "{when}: {name}");
        }
    };
    go(&mut app, 0.0);
    check(&mut app, "back");
    // Going away again without touching anything changes nothing.
    go(&mut app, 2000.0);
    let second = capture(app.world_mut(), "island", "");
    let ids = |file: &SaveFile| file.entities.iter().map(|entity| entity.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&second), ids(&saved));
    drop(app);

    let mut again = alone_in(&level, &file);
    let report = apply(again.world_mut(), &saved).unwrap();
    assert!(report.skipped.is_empty(), "{report:?}");
    wait_for(&mut again, |app| named(app, "Far Statue").len() == 1);
    let mine = my_pawn(&mut again).unwrap();
    assert!(place(&again, mine).translation.distance(Vec3::new(2000.0, -12.0, 0.92)) < 0.1, "where they were: {}", place(&again, mine).translation);
    assert!(named(&mut again, "Near Door").is_empty() && named(&mut again, "Near Coin").is_empty());
    assert_eq!(ids(&capture(again.world_mut(), "island", "")), ids(&saved), "saved before going back it is the same world");
    go(&mut again, 0.0);
    check(&mut again, "another day");
    let _ = std::fs::remove_file(&file);
}

/// What is destroyed is destroyed also when somebody names it, or when it is a piece of
/// something; what was hung somewhere stays; of two things with one name each has its own; and
/// a clock goes on from where it was.
#[test]
fn what_play_did_stays_done() {
    use oxide_gameplay::save::{SaveFile, apply, capture};
    let level = large_world_with(|world| {
        for x in [12.0, 14.0] {
            world.spawn((Name::new("Box"), Saveable::default(), Standing::default(), Transform::from_xyz(x, 9.0, 0.0), Visibility::default()));
        }
        world.spawn((Name::new("Bare"), Standing::default(), Transform::from_xyz(16.0, 9.0, 0.0), Visibility::default()));
        let pad = world.spawn_actor("Jump Pad", Transform::from_xyz(18.0, 9.0, 0.0).with_rotation(Quat::from_rotation_z(1.0))).unwrap();
        world.entity_mut(pad).insert(Name::new("Pad"));
    });
    let file = std::env::temp_dir().join(format!("oxide-done-{}.scn.ron", std::process::id()));
    let is_there = |app: &mut App| named(app, "Near Statue").len() == 1 && named(app, "Box").len() == 2 && named(app, "Pad").len() == 1;
    let mut app = alone_in(&level, &file);
    // What it takes away has to be there first: the pieces of the level come when they are read.
    wait_for(&mut app, |app| is_there(app) && ["Near Crate", "Near Door", "Near Coin"].iter().all(|name| named(app, name).len() == 1));
    // In a match that has been going on for a while.
    app.world_mut().resource_mut::<Step>().0 += 100_000;
    let now = |app: &App| app.world().resource::<Step>().0;

    let (statue, crate_, door, coin) = (the(&mut app, "Near Statue"), the(&mut app, "Near Crate"), the(&mut app, "Near Door"), the(&mut app, "Near Coin"));
    let touched = now(&app);
    app.world_mut().entity_mut(statue).insert(Standing { on: Some(crate_), points: 1, touched: Step(touched) });
    app.world_mut().entity_mut(crate_).despawn();
    app.world_mut().entity_mut(coin).despawn();
    let pieces = |app: &mut App, name: &str| {
        let root = the(app, name);
        app.world_mut().query::<(&ActorPart, &Name)>().iter(app.world()).filter(|(part, _)| part.instance == root).map(|(_, name)| name.to_string()).collect::<Vec<_>>()
    };
    let whole = pieces(&mut app, "Near Door");
    let piece = app.world_mut().query::<(Entity, &ActorPart)>().iter(app.world()).filter(|(entity, part)| part.instance == door && app.world().get::<Children>(*entity).is_none()).map(|(entity, _)| entity).next().unwrap();
    app.world_mut().entity_mut(piece).despawn();
    assert_eq!(pieces(&mut app, "Near Door").len(), whole.len() - 1);
    let hangs = Transform::from_xyz(0.0, 0.5, 2.0);
    let lamp = app.world_mut().spawn_actor("Pickup", hangs).unwrap();
    app.world_mut().entity_mut(lamp).insert((Name::new("Lamp"), ChildOf(statue)));
    let own = |app: &mut App| {
        let mut points: Vec<(i32, u32)> = named(app, "Box").into_iter().map(|entity| (place(app, entity).translation.x as i32, app.world().get::<Standing>(entity).unwrap().points)).collect();
        points.sort_unstable();
        points
    };
    for (index, entity) in named(&mut app, "Box").into_iter().enumerate() {
        app.world_mut().get_mut::<Standing>(entity).unwrap().points = 10 + index as u32;
    }
    let boxes = own(&mut app);
    app.update();
    let hung = |app: &App, lamp: Entity| app.world().get::<GlobalTransform>(lamp).unwrap().translation();
    let on_the_statue = place(&app, statue).translation + hangs.translation;
    // It floats a little up and down.
    let is_at = |it: Vec3, there: Vec3| it.truncate().distance(there.truncate()) < 1e-3 && (it.z - there.z).abs() < 0.11;
    assert!(is_at(hung(&app, lamp), on_the_statue));
    // An arrow in a piece of something.
    let pad = the(&mut app, "Pad");
    let base = app.world_mut().query::<(Entity, &ActorPart, &Name)>().iter(app.world()).find(|(_, part, name)| part.instance == pad && name.as_str() == "Base").unwrap().0;
    let arrow = app.world_mut().spawn_actor("Trigger Volume", hangs).unwrap();
    app.world_mut().entity_mut(arrow).insert((Name::new("Arrow"), ChildOf(base)));
    app.update();
    let in_the_pad = hung(&app, arrow);

    let check = |app: &mut App, when: &str, age: u32| {
        assert!(named(app, "Near Crate").is_empty() && named(app, "Near Coin").is_empty(), "{when}: they were destroyed");
        assert_eq!(pieces(app, "Near Door").len(), whole.len() - 1, "{when}: one was destroyed");
        assert_eq!(own(app), boxes, "{when}: each has its own");
        let (statue, lamp, bare) = (the(app, "Near Statue"), the(app, "Lamp"), the(app, "Bare"));
        assert_eq!(app.world().get::<ChildOf>(lamp).map(|parent| parent.parent()), Some(statue), "{when}: it hangs there");
        assert!(is_at(place(app, lamp).translation, hangs.translation) && is_at(hung(app, lamp), on_the_statue), "{when}: {}", hung(app, lamp));
        let arrow = the(app, "Arrow");
        let on = app.world().get::<ChildOf>(arrow).and_then(|parent| app.world().get::<ActorPart>(parent.parent())).map(|part| part.instance);
        assert_eq!(on, Some(the(app, "Pad")), "{when}: it is where it hit");
        assert!(hung(app, arrow).distance(in_the_pad) < 1e-3, "{when}: {}", hung(app, arrow));
        let since = now(app).wrapping_sub(app.world().get::<Standing>(statue).unwrap().touched.0);
        assert_eq!(since, age, "{when}: how long ago somebody touched the statue");
        assert!(app.world().get::<Standing>(bare).is_none(), "{when}: it was taken away from there");
    };
    // At the end, when nobody has looked at it since it arrived.
    go(&mut app, 2000.0);
    go(&mut app, 0.0);
    let bare = the(&mut app, "Bare");
    app.world_mut().entity_mut(bare).remove::<Standing>();
    for turn in 0..3 {
        go(&mut app, 2000.0);
        let lamp = the(&mut app, "Lamp");
        assert!(app.world().get::<ChildOf>(lamp).is_none(), "{turn}: it hangs from nobody");
        assert!(is_at(hung(&app, lamp), on_the_statue), "{turn}: it stays where it is, and not at {}", hung(&app, lamp));
        let arrow = the(&mut app, "Arrow");
        assert!(app.world().get::<ChildOf>(arrow).is_none() && hung(&app, arrow).distance(in_the_pad) < 1e-3, "{turn}: {}", hung(&app, arrow));
        go(&mut app, 0.0);
        let age = now(&app) - touched;
        check(&mut app, &format!("back, {turn}"), age);
    }
    // Where the lamp hangs, and far from there.
    let saved_there = capture(app.world_mut(), "island", "");
    go(&mut app, 2000.0);
    let saved_far = capture(app.world_mut(), "island", "");
    drop(app);

    // Another day, and one more after it: nobody went there in the meantime.
    let again = |saved: &SaveFile| {
        let saved: SaveFile = serde_json::from_str(&serde_json::to_string(saved).unwrap()).unwrap();
        let mut app = alone_in(&level, &file);
        let age = saved.step - touched;
        let report = apply(app.world_mut(), &saved).unwrap();
        assert!(report.skipped.is_empty(), "{report:?}");
        let loaded = now(&app);
        (app, loaded, age)
    };
    let (mut app, loaded, age) = again(&saved_there);
    wait_for(&mut app, is_there);
    app.update();
    let since = now(&app).wrapping_sub(loaded);
    check(&mut app, "saved there", age + since);
    drop(app);

    let (mut app, ..) = again(&saved_far);
    wait_for(&mut app, |app| named(app, "Far Statue").len() == 1);
    let second = capture(app.world_mut(), "island", "");
    let (age, first) = (saved_far.step - touched, app.world().resource::<Step>().0);
    drop(app);
    assert_eq!(second.step, first);
    let saved: SaveFile = serde_json::from_str(&serde_json::to_string(&second).unwrap()).unwrap();
    let mut app = alone_in(&level, &file);
    apply(app.world_mut(), &saved).unwrap();
    let loaded = now(&app);
    // The character is back where it was saved.
    wait_for(&mut app, |app| named(app, "Far Statue").len() == 1);
    go(&mut app, 0.0);
    let since = now(&app).wrapping_sub(loaded);
    // The second day began when the first save was opened, a few steps before it was saved.
    let row = &saved.entities.iter().find(|row| row.later != 0).expect("nobody was near it").later;
    let days = saved.step.wrapping_sub(row.wrapping_add(touched));
    assert!(days >= age && days < age + 5_000, "{days} and {age}");
    check(&mut app, "another day", days + since);
    let _ = std::fs::remove_file(&file);
}

impl Match {
    /// Until something is true, whatever the other threads take.
    fn until(&mut self, what: &str, is_so: impl Fn(&mut Self) -> bool) {
        let begun = std::time::Instant::now();
        while !is_so(self) {
            assert!(begun.elapsed() < Duration::from_secs(30), "it never happens: {what}");
            self.run(1);
            std::thread::yield_now();
        }
    }

    /// The character of a client, as the server has it.
    fn pawn_of(&mut self, client: usize) -> Entity {
        let world = self.clients[client].world_mut();
        let number = world.query_filtered::<&PlayerState, With<LocalPlayer>>().single(world).unwrap().number;
        let world = self.server.world_mut();
        let pawn = world.query::<(&PlayerState, &Controls)>().iter(world).find(|(player, _)| player.number == number).and_then(|(_, controls)| controls.pawn());
        pawn.expect("the client has a character")
    }

    /// The server puts the character of a client there.
    fn put(&mut self, client: usize, x: f32, y: f32) {
        let pawn = self.pawn_of(client);
        self.server.world_mut().get_mut::<Transform>(pawn).unwrap().translation = Vec3::new(x, y, 0.92);
    }

    /// Nobody is below the road, on any machine.
    fn nobody_fell(&mut self) {
        for app in std::iter::once(&mut self.server).chain(&mut self.clients) {
            let world = app.world_mut();
            for (at, name) in world.query_filtered::<(&Transform, Option<&Name>), With<oxide_gameplay::flow::PlayerPawn>>().iter(world) {
                assert!(at.translation.z > 0.7, "{name:?} is at {}", at.translation);
            }
        }
    }
}

/// What the server tells this machine of, besides the characters of the players: the names of
/// the things, and how far the farthest is from a point. Without the sparks: a script that does
/// not say where makes them in the origin of the world, also from the other end of it.
fn told(app: &mut App, from: f32) -> (Vec<String>, f32) {
    let world = app.world_mut();
    let pawns: Vec<Entity> = world.query_filtered::<Entity, With<oxide_gameplay::flow::PlayerPawn>>().iter(world).collect();
    let mut things = world.query_filtered::<(Entity, &GlobalTransform), With<Remote>>();
    let top = |mut entity: Entity| {
        while let Some(parent) = world.get::<ChildOf>(entity) {
            entity = parent.parent();
        }
        entity
    };
    let things: Vec<(Entity, f32)> = things.iter(world).filter(|(entity, _)| !pawns.contains(&top(*entity))).map(|(entity, at)| (entity, (at.translation().x - from).abs())).collect();
    let name = |entity: Entity| world.get::<Name>(entity).map_or_else(|| "?".to_owned(), |name| name.to_string());
    let mut names: Vec<String> = things.iter().map(|(entity, _)| if top(*entity) == *entity { name(*entity) } else { format!("{} of {}", name(*entity), name(top(*entity))) }).collect();
    names.retain(|name| name != "Spark");
    names.sort_unstable();
    (names, things.iter().map(|(_, far)| *far).fold(0.0, f32::max))
}

fn is_told_of(app: &mut App, name: &str) -> bool {
    named(app, name).iter().any(|entity| app.world().get::<Remote>(*entity).is_some())
}

/// Two players at the two ends of a road of two kilometres: each has what is near them and is
/// told of that alone, the server has both ends, and nobody falls.
#[test]
fn everybody_is_told_of_what_is_near() {
    let mut game = Match::in_a_large_world();
    game.join();
    game.join();
    game.until("both have the start", |game| (0..2).all(|client| is_told_of(&mut game.clients[client], "Near Door")));
    game.run(60);
    let (at_the_start, farthest) = told(&mut game.clients[0], 0.0);
    assert!(at_the_start.len() > 3 && farthest < 320.0, "{at_the_start:?}, up to {farthest} m");

    game.put(1, 2000.0, -12.0);
    game.until("the second has the other end", |game| {
        is_told_of(&mut game.clients[1], "Far Door") && named(&mut game.clients[1], "Near Statue").is_empty() && named(&mut game.server, "Far Statue").len() == 1
    });
    game.run(100);
    game.nobody_fell();
    // The host stayed at the start, and has both ends.
    assert!(named(&mut game.server, "Near Statue").len() == 1 && named(&mut game.server, "Far Statue").len() == 1);
    let (near, farthest) = told(&mut game.clients[0], 0.0);
    assert_eq!(near, at_the_start, "what happens at the other end is not its business");
    assert!(farthest < 320.0, "{farthest} m");
    assert!(named(&mut game.clients[0], "Far Door").is_empty());
    let (_, farthest) = told(&mut game.clients[1], 2000.0);
    assert!(farthest < 320.0, "{farthest} m");

    // The second opens a door by standing there, somebody takes the coin, and something is made.
    game.put(1, 2004.0, 0.6);
    game.run(80);
    let door = the(&mut game.server, "Far Door");
    let state = |app: &mut App| {
        let door = named(app, "Far Door")[0];
        *app.world().get::<DoorState>(door).unwrap()
    };
    assert_ne!(state(&mut game.server), DoorState::default());
    assert_eq!(state(&mut game.clients[1]), state(&mut game.server));
    let coin = the(&mut game.server, "Far Coin");
    game.server.world_mut().entity_mut(coin).despawn();
    let made = game.server.world_mut().spawn_actor("Pickup", Transform::from_xyz(2010.0, 5.0, 0.0)).unwrap();
    game.server.world_mut().entity_mut(made).insert(Name::new("Made Coin"));
    game.until("what was made is there, and what was taken is not", |game| {
        named(&mut game.clients[1], "Far Coin").is_empty() && told(&mut game.clients[1], 2000.0).0.len() > 3 && !named(&mut game.clients[1], "Made Coin").is_empty()
    });
    game.run(20);
    assert_eq!(told(&mut game.clients[0], 0.0).0, at_the_start);
    assert!(named(&mut game.clients[0], "Made Coin").is_empty());

    // The first goes there too, and finds what happened.
    game.put(0, 1990.0, -12.0);
    game.until("the first has the other end", |game| is_told_of(&mut game.clients[0], "Far Door") && !named(&mut game.clients[0], "Made Coin").is_empty());
    game.run(60);
    game.nobody_fell();
    assert_eq!(state(&mut game.clients[0]), *game.server.world().get::<DoorState>(door).unwrap());
    assert!(named(&mut game.clients[0], "Far Coin").is_empty() && named(&mut game.clients[0], "Near Door").is_empty());
    for name in ["Far Door", "Far Crate", "Far Statue", "Made Coin"] {
        for app in std::iter::once(&mut game.server).chain(&mut game.clients) {
            assert_eq!(named(app, name).len(), 1, "{name}");
        }
    }
}

/// What walked or was pushed from one end of the world to the other is seen by who is there,
/// and by who has the place that it left.
#[test]
fn a_guest_from_far_away() {
    let mut game = Match::in_a_large_world();
    game.join();
    game.join();
    game.put(1, 2000.0, -12.0);
    game.until("each has their end", |game| is_told_of(&mut game.clients[0], "Near Crate") && is_told_of(&mut game.clients[1], "Far Crate"));
    assert!(named(&mut game.clients[1], "Near Crate").is_empty());

    let there = Vec3::new(2006.0, -6.0, 0.5);
    let crate_ = the(&mut game.server, "Near Crate");
    game.server.world_mut().get_mut::<Transform>(crate_).unwrap().translation = there;
    let is_there = |app: &mut App| named(app, "Near Crate").first().is_some_and(|entity| place(app, *entity).translation.distance(there) < 0.1);
    game.until("the crate is seen where it is", |game| (0..2).all(|client| is_there(&mut game.clients[client])));
    game.run(30);
    assert!(is_there(&mut game.server) && (0..2).all(|client| is_there(&mut game.clients[client])), "and it stays there");
    assert_eq!(named(&mut game.clients[1], "Near Crate").len(), 1);

    // Back where it was: at the other end there is nothing of it.
    game.server.world_mut().get_mut::<Transform>(crate_).unwrap().translation = Vec3::new(-6.0, 6.0, 0.5);
    game.until("the crate went", |game| named(&mut game.clients[1], "Near Crate").is_empty());
    game.run(30);
    assert!(named(&mut game.clients[1], "Near Crate").is_empty());
    let here = the(&mut game.clients[0], "Near Crate");
    assert!(place(&game.clients[0], here).translation.distance(Vec3::new(-6.0, 6.0, 0.5)) < 0.1);
}

/// Who leaves a place and is back at once has it as the server has it, and not as the level.
#[test]
fn there_and_back_at_once() {
    let mut game = Match::in_a_large_world();
    game.join();
    game.until("it has the start", |game| is_told_of(&mut game.clients[0], "Near Statue") && is_told_of(&mut game.clients[0], "Near Door"));
    let statue = the(&mut game.server, "Near Statue");
    game.server.world_mut().entity_mut(statue).insert(Standing { on: None, points: 9, ..default() });
    let points = |app: &mut App| named(app, "Near Statue").first().and_then(|statue| app.world().get::<Standing>(*statue)).map(|standing| standing.points);
    for turn in 0..6 {
        game.put(0, 2000.0, -12.0);
        // Sometimes before anything arrives, sometimes after.
        game.run(6 + turn * 17);
        game.put(0, 0.0, -12.0);
        game.run(3 + turn * 5);
    }
    game.until("it is as on the server", |game| is_told_of(&mut game.clients[0], "Near Statue") && points(&mut game.clients[0]) == Some(9));
    game.run(60);
    assert_eq!(points(&mut game.clients[0]), Some(9));
    game.nobody_fell();
}
