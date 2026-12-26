//! A server and its clients with a level made of actors, over the network of this machine.

use super::*;
use crate::actors::WorldActorExt;
use bevy::time::TimeUpdateStrategy;
use oxide_gameplay::mechanisms::DoorState;
use oxide_physics::Velocity;
use std::time::Duration;

const LEVEL: &str = "levels/test.scn.ron";

fn app() -> App {
    let mut app = crate::actors::tests::app();
    app.add_plugins((bevy::state::app::StatesPlugin, bevy::input::InputPlugin, oxide_physics::OxidePhysicsPlugin))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 64.0)))
        .insert_resource(GameMode { start_in_menu: false, lives: 0, respawn_delay_secs: 0.2, ..default() })
        .init_resource::<CurrentLevel>()
        .add_plugins(oxide_gameplay::OxideGameplayPlugin)
        .add_plugins(NetGluePlugin { launch: default(), title: format!("Oxide Net Tests {}", std::process::id()) })
        .insert_resource(WhoIAm::default());
    #[cfg(feature = "animation")]
    app.register_type::<oxide_animation::Animator>().register_type::<oxide_animation::CharacterAnimation>();
    app.finish();
    app.cleanup();
    app
}

/// The text of a level: a floor, a crate, a door, a platform, coins, and a start whose
/// actor everybody gets.
fn level() -> String {
    let mut app = app();
    let world = app.world_mut();
    world.spawn((Name::new("Floor"), RigidBody::Static, Collider::Cuboid { size: Vec3::new(80.0, 80.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5), Visibility::default()));
    world.spawn((Name::new("Crate"), RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(-6.0, 0.0, 0.5), Visibility::default()));
    world.spawn((PlayerStart { actor: "Third Person Player".to_owned(), ..default() }, Name::new("Start"), Transform::from_xyz(0.0, 0.0, 0.92)));
    for (name, actor, at) in [("Door", "Door", Vec3::new(4.0, 0.0, 0.0)), ("Lift", "Moving Platform", Vec3::new(0.0, 12.0, 0.0)), ("Near Coin", "Pickup", Vec3::new(-2.5, 0.0, 0.0)), ("Far Coin", "Pickup", Vec3::new(20.0, 20.0, 0.0))] {
        let entity = world.spawn_actor(actor, Transform::from_translation(at)).unwrap();
        world.entity_mut(entity).insert(Name::new(name));
    }
    crate::scene::serialize(world).unwrap().0
}

struct Match {
    server: App,
    clients: Vec<App>,
    file: PathBuf,
}

impl Drop for Match {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

impl Match {
    fn new() -> Self {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let file = std::env::temp_dir().join(format!("oxide-net-{}-{count}.scn.ron", std::process::id()));
        std::fs::write(&file, level()).unwrap();
        let mut server = app();
        open(server.world_mut(), &file);
        server.world_mut().write_message(SessionRequest::Host(HostOptions { port: 0, this_machine_only: true, ..default() }));
        for _ in 0..10 {
            server.update();
        }
        Self { server, clients: Vec::new(), file }
    }

    fn join(&mut self) {
        let port = self.server.world().resource::<Session>().port;
        let mut client = app();
        client.world_mut().write_message(SessionRequest::Join(JoinOptions { address: format!("127.0.0.1:{port}") }));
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
    initializes(name_objects);
    initializes(take_away_gone);
    initializes(follow_level);
}
