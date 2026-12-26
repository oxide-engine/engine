//! A server and its clients in one program, step by step, over the network of this machine.

use super::*;
use crate::flow::{GameFlow, GameMode, PlayerPawn, PlayerSpawner, PlayerStart};
use crate::input::InjectedInput;
use bevy::time::TimeUpdateStrategy;
use oxide_axes::{FORWARD, RIGHT};
use oxide_net::online::{GameName, HostOptions, JoinOptions, LookForServers, ServerList, LevelReady, Places, Session, SessionRequest, SessionState, SlowNetwork};
use oxide_net::Shared;
use oxide_physics::{Collider, OxidePhysicsPlugin};
use std::time::Duration;

/// What a game would write: one shared component, and the rest follows from it.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default)]
#[require(ThirdPersonController, PlayerPawn)]
struct Hero {
    health: f32,
}

const FLOOR: u64 = 1;
const CRATE: u64 = 2;

fn app(role: &str) -> App {
    let mut app = App::new();
    if std::env::var_os("OXIDE_TEST_LOG").is_some() {
        app.add_plugins(bevy::log::LogPlugin::default());
    }
    app.add_plugins((MinimalPlugins, TransformPlugin, bevy::state::app::StatesPlugin, bevy::input::InputPlugin, OxidePhysicsPlugin))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 64.0)))
        .insert_resource(GameMode { start_in_menu: false, lives: 3, respawn_delay_secs: 0.5, ..default() })
        .insert_resource(WhoIAm { name: role.to_owned(), ..default() })
        .insert_resource(PlayerSpawner::new(|commands, at| commands.spawn((Hero { health: 100.0 }, at)).id()))
        .add_plugins(crate::OxideGameplayPlugin)
        .share::<Hero>()
        .add_observer(|level: On<MatchLevel>, mut commands: Commands| commands.trigger(LevelReady { generation: level.generation }));
    // The level, as every machine reads it from its own file.
    let at = Transform::from_xyz(0.0, 0.0, 0.92);
    app.world_mut().spawn((PlayerStart::default(), at, GlobalTransform::from(at)));
    app.world_mut().spawn((ObjectId::placed("level", FLOOR), RigidBody::Static, Collider::Cuboid { size: Vec3::new(80.0, 80.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
    app.world_mut().spawn((ObjectId::placed("level", CRATE), RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Transform::from_xyz(6.0, 0.0, 0.5)));
    app.finish();
    app.cleanup();
    app
}

struct Match {
    server: App,
    clients: Vec<App>,
}

impl Match {
    fn new(clients: usize, slow: SlowNetwork) -> Self {
        let mut server = app("host");
        server.world_mut().write_message(SessionRequest::Host(HostOptions { port: 0, this_machine_only: true, ..default() }));
        for _ in 0..5 {
            server.update();
        }
        let port = server.world().resource::<Session>().port;
        assert_eq!(server.world().resource::<Session>().state, SessionState::Hosting);
        let clients = (0..clients)
            .map(|index| {
                let mut client = app(&format!("client {index}"));
                client.insert_resource(slow);
                client.world_mut().write_message(SessionRequest::Join(JoinOptions { address: format!("127.0.0.1:{port}"), ..default() }));
                client
            })
            .collect();
        let mut all = Self { server, clients };
        for _ in 0..400 {
            all.run(1);
            if all.clients.iter_mut().all(|client| pawn_of_me(client).is_some()) {
                all.run(60);
                return all;
            }
        }
        panic!("nobody joined: {:?}", all.clients.iter().map(|client| client.world().resource::<Session>().clone()).collect::<Vec<_>>());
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

fn pawn_of_me(app: &mut App) -> Option<Entity> {
    app.world_mut().query_filtered::<&Controls, With<LocalPlayer>>().iter(app.world()).next()?.pawn()
}

/// The character of the player with this number.
fn pawn(app: &mut App, number: u32) -> Option<Entity> {
    app.world_mut().query::<(&PlayerState, &Controls)>().iter(app.world()).find(|(player, _)| player.number == number)?.1.pawn()
}

fn at(app: &mut App, number: u32) -> Vec3 {
    let pawn = pawn(app, number).unwrap_or_else(|| panic!("player {number} has no character"));
    app.world().get::<Transform>(pawn).unwrap().translation
}

fn numbers(app: &mut App) -> Vec<(u32, bool, String)> {
    let mut all: Vec<_> = app.world_mut().query::<(&PlayerState, Has<LocalPlayer>)>().iter(app.world()).map(|(player, local)| (player.number, local, player.name.clone())).collect();
    all.sort();
    all
}

fn hold(app: &mut App, action: &str, value: Vec2) {
    app.world_mut().resource_mut::<InjectedInput>().hold(action, value);
}

#[test]
fn everybody_sees_everybody() {
    let mut all = Match::new(2, default());
    let expected = |me: u32| vec![(1, me == 1, "host".to_owned()), (2, me == 2, "client 0".to_owned()), (3, me == 3, "client 1".to_owned())];
    let server = numbers(&mut all.server);
    // Which of the two came first is up to the network.
    if server[1].2 == "client 0" {
        assert_eq!(server, expected(1));
        assert_eq!(numbers(&mut all.clients[0]), expected(2));
        assert_eq!(numbers(&mut all.clients[1]), expected(3));
    }
    for number in 1..=3 {
        let truth = at(&mut all.server, number);
        for client in &mut all.clients {
            assert!(at(client, number).distance(truth) < 0.02, "player {number}: {} {truth}", at(client, number));
            let pawn = pawn(client, number).unwrap();
            assert_eq!(client.world().get::<Hero>(pawn).unwrap().health, 100.0);
            assert!(client.world().get::<ThirdPersonController>(pawn).is_some(), "what the component requires is there too");
        }
    }
    for client in &mut all.clients {
        assert_eq!(client.world().resource::<State<GameState>>().get(), &GameState::Playing);
        let mine = pawn_of_me(client).unwrap();
        assert!(client.world().get::<Predicted>(mine).is_some() && client.world().get::<Copied>(mine).is_none());
        let crates = client.world_mut().query_filtered::<(), (With<ObjectId>, With<Copied>)>().iter(client.world()).count();
        assert_eq!(crates, 1, "the crate of the level is the same one, and only shown");
    }
}

/// A client walks: the server moves its character, and the other client sees it walk.
#[test]
fn a_client_walks() {
    let mut all = Match::new(2, default());
    let number = all.clients[0].world_mut().query_filtered::<&PlayerState, With<LocalPlayer>>().single(all.clients[0].world()).unwrap().number;
    let before = at(&mut all.server, number);
    hold(&mut all.clients[0], crate::character::actions::MOVE, Vec2::Y);
    all.run(64);
    hold(&mut all.clients[0], crate::character::actions::MOVE, Vec2::ZERO);
    all.run(40);
    let truth = at(&mut all.server, number);
    let walked = truth - before;
    assert!((walked.length() - 2.0).abs() < 0.15, "walked {walked}");
    for client in &mut all.clients {
        assert!(at(client, number).distance(truth) < 0.03, "{} {truth}", at(client, number));
    }
}

/// 150 ms there and back: the character answers in the frame after the key, the server
/// agrees with nearly every step, and in the end it is where the server has it.
#[test]
fn a_character_answers_at_once_far_from_the_server() {
    for slow in [SlowNetwork { delay_ms: 150.0, ..default() }, SlowNetwork { delay_ms: 150.0, jitter_ms: 20.0, lost_percent: 3.0 }] {
        let mut all = Match::new(1, slow);
        all.run(200);
        let mine = pawn_of_me(&mut all.clients[0]).unwrap();
        let start = at(&mut all.clients[0], 2);
        hold(&mut all.clients[0], crate::character::actions::MOVE, Vec2::Y);
        all.run(3);
        let moved = at(&mut all.clients[0], 2).distance(start);
        assert!(moved > 0.05, "it moves within three frames: {moved}");
        let mut worst: f32 = 0.0;
        let mut shown = all.clients[0].world().get::<GlobalTransform>(mine).unwrap().translation();
        for frame in 0..400 {
            // Turns, stops, jumps, and pushes against the crate of the level.
            let way = match frame / 50 % 4 {
                0 => Vec2::Y,
                1 => Vec2::new(0.7, 0.7),
                2 => Vec2::ZERO,
                _ => Vec2::new(-1.0, 0.0),
            };
            hold(&mut all.clients[0], crate::character::actions::MOVE, way);
            if frame % 70 == 10 {
                all.clients[0].world_mut().resource_mut::<InjectedInput>().tap(crate::character::actions::JUMP);
            }
            all.run(1);
            let now = all.clients[0].world().get::<GlobalTransform>(mine).unwrap().translation();
            worst = worst.max(now.distance(shown));
            shown = now;
        }
        // At 2 m/s, or jumping at 6 m/s, a frame is a few centimetres: the picture never jumps.
        assert!(worst < 0.2, "{slow:?}: {worst} m in a frame");
        hold(&mut all.clients[0], crate::character::actions::MOVE, Vec2::ZERO);
        all.run(80);
        let (here, there) = (at(&mut all.clients[0], 2), at(&mut all.server, 2));
        assert!(here.distance(there) < 0.02, "{slow:?}: {here} {there}");
        let history = all.clients[0].world().get::<CharacterHistory>(mine).unwrap();
        println!("{slow:?}: {} corrections in 7 s, {worst:.3} m at most in a frame", history.corrections);
        assert!(history.corrections < 40, "{slow:?}: {} corrections", history.corrections);
    }
}

/// Damage, score and lives are the server's, and everybody knows them.
#[test]
fn the_server_decides() {
    let mut all = Match::new(1, default());
    let hero = pawn(&mut all.server, 2).unwrap();
    all.server.world_mut().get_mut::<Hero>(hero).unwrap().health = 30.0;
    all.server.world_mut().write_message(GameFlow::AddScore { points: 7, player: Some(hero) });
    all.run(10);
    let copy = pawn(&mut all.clients[0], 2).unwrap();
    assert_eq!(all.clients[0].world().get::<Hero>(copy).unwrap().health, 30.0);
    assert_eq!(all.clients[0].world().resource::<MatchState>().score, 7);
    // What a client writes counts for nothing.
    all.clients[0].world_mut().write_message(GameFlow::AddScore { points: 100, player: None });
    all.clients[0].world_mut().write_message(GameFlow::End { result: crate::flow::MatchResult::Won, reason: "cheating".into() });
    all.run(10);
    assert_eq!(all.server.world().resource::<MatchState>().score, 7);
    assert_eq!(all.server.world().resource::<State<GameState>>().get(), &GameState::Playing);
    // The character goes, and another comes.
    all.server.world_mut().write_message(GameFlow::PlayerDied(Some(hero)));
    all.run(12);
    assert_eq!(pawn(&mut all.clients[0], 2), None);
    let lives: Vec<u32> = all.clients[0].world_mut().query_filtered::<&PlayerState, With<LocalPlayer>>().iter(all.clients[0].world()).map(|player| player.lives_left).collect();
    assert_eq!(lives, [2]);
    all.run(50);
    assert!(pawn_of_me(&mut all.clients[0]).is_some_and(|pawn| all.clients[0].world().get::<Hero>(pawn).unwrap().health == 100.0));
}

/// A crate pushed on the server moves on the client, where nothing else moves it.
#[test]
fn a_body_of_the_level_moves_for_everybody() {
    let mut all = Match::new(1, default());
    let find = |app: &mut App| app.world_mut().query::<(Entity, &ObjectId)>().iter(app.world()).find(|(_, id)| **id == ObjectId::placed("level", CRATE)).unwrap().0;
    let (truth, copy) = (find(&mut all.server), find(&mut all.clients[0]));
    all.server.world_mut().entity_mut(truth).insert(oxide_physics::Velocity { linear: RIGHT * 6.0, angular: Vec3::ZERO });
    all.run(200);
    let truth = *all.server.world().get::<Transform>(truth).unwrap();
    let copy = *all.clients[0].world().get::<Transform>(copy).unwrap();
    assert!(truth.translation.y > 0.5, "{truth:?}");
    assert!(copy.translation.distance(truth.translation) < 0.01 && copy.rotation.angle_between(truth.rotation) < 0.01, "{copy:?} {truth:?}");
}

/// Made during play, with the only component that says it is shared; and taken away.
#[test]
fn something_made_during_play_arrives_and_goes() {
    let mut all = Match::new(1, default());
    let made = all.server.world_mut().spawn((Shared, Transform::from_xyz(1.0, 2.0, 3.0))).id();
    all.server.world_mut().spawn((OnlyHere, Shared, Transform::default()));
    all.run(10);
    let find = |app: &mut App| -> Vec<Vec3> { app.world_mut().query_filtered::<&Transform, With<Shared>>().iter(app.world()).map(|at| at.translation).collect() };
    assert_eq!(find(&mut all.clients[0]), [Vec3::new(1.0, 2.0, 3.0)]);
    all.server.world_mut().despawn(made);
    all.run(10);
    assert_eq!(find(&mut all.clients[0]), []);
}

/// Who leaves is gone for the others, and alone again.
#[test]
fn leaving() {
    let mut all = Match::new(2, default());
    all.clients[1].world_mut().write_message(SessionRequest::Leave);
    all.run(30);
    assert_eq!(numbers(&mut all.server).len(), 2);
    assert_eq!(numbers(&mut all.clients[0]).len(), 2);
    let gone = &mut all.clients[1];
    assert_eq!(*gone.world().resource::<Role>(), Role::Alone);
    assert_eq!(numbers(gone), [(1, true, "client 1".to_owned())]);
    assert_eq!(gone.world_mut().query::<&Places>().iter(gone.world()).count(), 1, "the crate of the level stays");
    // The server closes: the reason is said.
    all.server.world_mut().write_message(SessionRequest::Leave);
    all.run(30);
    let session = all.clients[0].world().resource::<Session>().clone();
    assert_eq!((session.state, session.error.as_str()), (SessionState::Offline, "the match was closed"));
    assert_eq!(numbers(&mut all.server), [(1, true, "host".to_owned())]);
    assert_eq!(all.server.world().resource::<State<GameState>>().get(), &GameState::Playing, "who hosted plays on");
}

/// Presses are not lost with the packets that carried them.
#[test]
fn a_bad_network_loses_no_jump() {
    let mut all = Match::new(1, SlowNetwork { delay_ms: 120.0, jitter_ms: 30.0, lost_percent: 10.0 });
    let mut jumps = 0;
    for _ in 0..12 {
        all.clients[0].world_mut().resource_mut::<InjectedInput>().tap(crate::character::actions::JUMP);
        let mut up = false;
        for _ in 0..60 {
            all.run(1);
            let hero = pawn(&mut all.server, 2).unwrap();
            up |= !all.server.world().get::<CharacterState>(hero).unwrap().grounded;
        }
        jumps += up as u32;
    }
    assert_eq!(jumps, 12);
    let clock = *all.clients[0].world().resource::<NetClock>();
    let ahead = all.clients[0].world().resource::<Step>().since(all.server.world().resource::<Step>().0);
    assert!((4..20).contains(&ahead), "{ahead} steps ahead, {clock:?}");
}

#[test]
fn input_goes_there_and_back() {
    let names = StepActions { names: std::sync::Arc::new(["a", "b", "c", "d"].map(str::to_owned).to_vec()) };
    let actions = vec![StepAction::default(), StepAction { value: [700, -300], pressed: true, just_pressed: true, just_released: false }];
    let input = PlayerInput::made_of(actions, 1000, -20, Some([5, 6]), &names);
    let back = WireInput::new(&input).read(&names);
    assert_eq!(back, input);
    assert!(back.just_pressed("b") && !back.pressed("a") && back.axis2d("b") == Vec2::new(0.7, -0.3));
    // Made by hand by somebody who wants to break the server.
    let odd = WireInput { yaw: 0, pitch: 0, steer: None, actions: vec![(255, 7, [i16::MIN, i16::MAX]); 300] };
    assert_eq!(odd.read(&names).actions, []);
}

#[test]
fn a_queue_waits_holds_and_gives_up() {
    let names = StepActions::default();
    let press = |yaw: u16| PlayerInput::made_of(vec![StepAction { value: [1000, 0], pressed: true, just_pressed: true, just_released: false }], yaw, 0, None, &names);
    let mut queue = InputQueue::default();
    queue.hear(Step(10), 12, press(2));
    queue.hear(Step(10), 11, press(1));
    queue.hear(Step(10), 11, press(9));
    queue.hear(Step(10), 10 + TOO_EARLY as u32 + 1, press(9));
    let first = queue.take(Step(11), &default());
    assert_eq!(first.yaw, 1);
    let second = queue.take(Step(12), &first);
    assert_eq!((second.yaw, queue.waiting.len()), (2, 0));
    // Nothing arrived: it goes on holding, without pressing again.
    let mut held = queue.take(Step(13), &second);
    assert!(held.actions[0].pressed && !held.actions[0].just_pressed);
    // The press of the step that is over still counts.
    queue.hear(Step(13), 13, press(7));
    held = queue.take(Step(14), &held);
    assert!(held.actions[0].just_pressed);
    for step in 15..15 + HELD_STEPS {
        held = queue.take(Step(step), &held);
    }
    assert!(held.actions.is_empty(), "after half a second it lets go");
}

#[test]
fn systems_have_no_access_conflicts() {
    fn initializes<M>(system: impl IntoSystem<(), (), M>) {
        let mut world = World::new();
        world.init_resource::<Messages<InputPacket>>();
        IntoSystem::into_system(system).initialize(&mut world);
    }
    initializes(share_bodies);
    initializes(hear_input);
    initializes(input_of_the_others);
    initializes(tell_characters);
    initializes(tell_ping);
    initializes(take_my_place);
    initializes(whose_is_what);
    initializes(show_characters);
    initializes(tell_owners);
    initializes(hear_of_my_pawn);
    initializes(send_input);
    let _ = FORWARD;
}

/// A server for two has no place for a third.
#[test]
fn a_full_match_says_so() {
    let mut all = Match::new(1, default());
    all.server.world_mut().write_message(SessionRequest::Leave);
    all.run(20);
    all.server.world_mut().write_message(SessionRequest::Host(HostOptions { port: 0, max_players: 2, this_machine_only: true, ..default() }));
    all.run(5);
    let port = all.server.world().resource::<Session>().port;
    all.clients.push(app("late"));
    for client in &mut all.clients {
        client.world_mut().write_message(SessionRequest::Join(JoinOptions { address: format!("127.0.0.1:{port}"), ..default() }));
    }
    all.run(100);
    let mut errors: Vec<String> = all.clients.iter().map(|client| client.world().resource::<Session>().error.clone()).collect();
    errors.sort();
    assert_eq!(errors, ["", "the match is full"]);
}

/// A machine that was held for a while, or that guessed the delay badly when it joined: the
/// clock finds its place, forwards and backwards, and stays there.
#[test]
fn a_clock_that_is_far_off() {
    let mut all = Match::new(1, SlowNetwork { delay_ms: 150.0, jitter_ms: 10.0, lost_percent: 1.0 });
    for off in [400, -400, 40, -40] {
        let step = all.clients[0].world().resource::<oxide_net::Step>().0;
        all.clients[0].world_mut().resource_mut::<oxide_net::Step>().0 = step.wrapping_add_signed(off);
        all.run(160);
        let before = all.clients[0].world().resource::<NetClock>().leaps;
        for _ in 0..4 {
            all.run(40);
            let there = all.server.world().resource::<oxide_net::Step>().0;
            let ahead = all.clients[0].world().resource::<oxide_net::Step>().since(there);
            assert!((4..40).contains(&ahead), "after {off}: {ahead}");
        }
        assert_eq!(all.clients[0].world().resource::<NetClock>().leaps, before, "after {off}: it goes on leaping");
        // And who plays is heard.
        let from = at(&mut all.server, 2);
        hold(&mut all.clients[0], "character.move", Vec2::Y);
        all.run(80);
        hold(&mut all.clients[0], "character.move", Vec2::ZERO);
        all.run(80);
        assert!(at(&mut all.server, 2).distance(from) > 1.0, "after {off}");
    }
}

/// The machine of the server turns off: there is no time for a goodbye.
#[test]
fn a_server_that_closes_is_not_a_connection_that_is_lost() {
    let mut all = Match::new(1, default());
    all.server.world_mut().write_message(AppExit::Success);
    all.server.update();
    for _ in 0..20 {
        all.clients[0].update();
    }
    let session = all.clients[0].world().resource::<Session>();
    assert_eq!((session.state, session.error.as_str()), (SessionState::Offline, "the match was closed"));
}

/// With the password one gets in; without it, or with another, nobody answers.
#[test]
fn a_password() {
    let mut server = app("host");
    server.world_mut().write_message(SessionRequest::Host(HostOptions { port: 0, this_machine_only: true, password: "seven dwarfs".to_owned(), ..default() }));
    server.update();
    server.update();
    let port = server.world().resource::<Session>().port;
    let mut try_with = |password: &str, frames: usize| {
        let mut client = app("client");
        client.world_mut().write_message(SessionRequest::Join(JoinOptions { address: format!("127.0.0.1:{port}"), password: password.to_owned(), ..default() }));
        for _ in 0..frames {
            server.update();
            client.update();
        }
        (client.world().resource::<Session>().state, numbers(&mut server).len())
    };
    // Two seconds: enough for whoever is let in.
    assert_eq!(try_with("", 128), (SessionState::Connecting, 1));
    assert_eq!(try_with("eight dwarfs", 128), (SessionState::Connecting, 1));
    assert_eq!(try_with("seven dwarfs", 128), (SessionState::Playing, 2));
}

#[test]
fn nobody_answers() {
    let mut client = app("client");
    // A port that is surely free: it was just given to somebody who left.
    let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    client.world_mut().write_message(SessionRequest::Join(JoinOptions { address: format!("127.0.0.1:{port}"), ..default() }));
    // Ten seconds: nobody sits longer in front of a menu that says nothing.
    for _ in 0..64 * 10 {
        client.update();
        let session = client.world().resource::<Session>();
        if session.state == SessionState::Offline && !session.error.is_empty() {
            assert!(session.error.starts_with("nobody answered"), "{}", session.error);
            assert_eq!(*client.world().resource::<Role>(), Role::Alone);
            return;
        }
    }
    panic!("it waits for ever: {:?}", client.world().resource::<Session>());
}

/// A server of `game` that anybody on this machine can find.
fn listed(game: &str, name: &str, announce: Vec<String>) -> (App, String) {
    let mut server = app(name);
    server.insert_resource(GameName(game.to_owned()));
    let options = HostOptions { port: 0, this_machine_only: true, name: format!("The {name}"), password: "ab".to_owned(), max_players: 5, announce, ..default() };
    server.world_mut().write_message(SessionRequest::Host(options));
    server.world_mut().insert_resource(MatchLevel { path: "levels/camp.scn.ron".to_owned(), ..default() });
    for _ in 0..3 {
        server.update();
    }
    let port = server.world().resource::<Session>().port;
    (server, format!("127.0.0.1:{port}"))
}

#[test]
fn a_menu_lists_the_servers_that_one_of_them_knows() {
    let (first, address) = listed("Camp", "first", Vec::new());
    let (second, second_address) = listed("Camp", "second", vec![address.clone()]);
    // Of another game: it says that it is there, and nobody listens.
    let (other, _) = listed("Something else", "other", vec![address.clone()]);
    let mut servers = [first, second, other];
    let mut client = app("client");
    client.insert_resource(GameName("Camp".to_owned()));
    let mut found = ServerList::default();
    for turn in 0..600 {
        for server in &mut servers {
            server.update();
        }
        client.update();
        // The names are resolved beside the game.
        std::thread::sleep(Duration::from_millis(1));
        if turn == 100 {
            client.world_mut().write_message(LookForServers { nearby: false, addresses: vec![address.clone()] });
        }
        found = client.world().resource::<ServerList>().clone();
        if turn > 101 && !found.looking {
            break;
        }
    }
    assert!(!found.looking, "it ends by itself");
    let mut shown: Vec<_> = found.servers.iter().map(|server| (server.name.as_str(), server.address.as_str())).collect();
    shown.sort_unstable();
    assert_eq!(shown, [("The first", address.as_str()), ("The second", second_address.as_str())]);
    let server = &found.servers[0];
    assert_eq!((server.players, server.max_players, server.password, server.level.as_str(), server.other_version), (1, 5, true, "camp", false));

    // It is an address to join at, and a full list does not trouble who plays.
    client.world_mut().write_message(SessionRequest::Join(JoinOptions { address: found.servers[0].address.clone(), password: "ab".to_owned(), ..default() }));
    for _ in 0..400 {
        for server in &mut servers {
            server.update();
        }
        client.update();
    }
    assert_eq!(client.world().resource::<Session>().state, SessionState::Playing);
}
