//! The trial of phase 0 (`docs/multiplayer.md`): a server with bodies that never rest and
//! clients in another process, over UDP on this machine.
//!
//! ```text
//! cargo run --release -p oxide_net --features online --example bench_net -- --clients 8 --bodies 200 --seconds 20
//! ```
//!
//! Writes how long a frame of the server takes, what each client receives, and how far what
//! the clients show is from where the server had it at that time.

use bevy::app::ScheduleRunnerPlugin;
use bevy::prelude::*;
use oxide_net::online::replicon::prelude::*;
use oxide_net::online::*;
use oxide_net::{NetCorePlugin, Role, ShareAppExt, Step};
use oxide_physics::{Collider, OxidePhysicsPlugin, RigidBody, Velocity};
use std::time::{Duration, Instant};

#[derive(Component, Reflect, Default, Clone, PartialEq)]
#[reflect(Component, Default)]
struct Body {
    number: u32,
    health: f32,
}

fn argument(name: &str, default: u32) -> u32 {
    let mut args = std::env::args();
    args.find(|arg| arg == name).and_then(|_| args.next()).and_then(|value| value.parse().ok()).unwrap_or(default)
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins.set(ScheduleRunnerPlugin::run_loop(Duration::from_secs_f64(1.0 / 60.0))), TransformPlugin, NetCorePlugin)).share::<Body>().add_plugins(NetPlugin);
    app
}

fn main() {
    if std::env::args().any(|arg| arg == "--as-clients") { clients() } else { server() }
}

#[derive(Resource, Default)]
struct Frames {
    started: Option<Instant>,
    times: Vec<Duration>,
}

fn server() {
    let (count, bodies, seconds) = (argument("--clients", 8), argument("--bodies", 200), argument("--seconds", 20));
    let mut app = app();
    app.add_plugins((bevy::log::LogPlugin::default(), OxidePhysicsPlugin)).init_resource::<Frames>();
    app.add_systems(Startup, move |mut commands: Commands, mut requests: MessageWriter<SessionRequest>| {
        commands.spawn((RigidBody::Static, Collider::Cuboid { size: Vec3::new(80.0, 80.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
        for number in 0..bodies {
            let place = Vec3::new((number % 15) as f32 * 3.0 - 22.0, (number / 15) as f32 * 3.0 - 22.0, 1.0 + (number % 4) as f32);
            commands.spawn((Body { number, health: 100.0 }, RigidBody::Dynamic, Collider::Cuboid { size: Vec3::ONE }, Velocity::default(), Transform::from_translation(place)));
        }
        requests.write(SessionRequest::Host(HostOptions { port: 0, max_players: count, dedicated: true, this_machine_only: true, ..default() }));
    });
    // Nothing ever rests: the worst case.
    app.add_systems(FixedUpdate, |step: Res<Step>, mut bodies: Query<(&Body, &mut Velocity, &Transform)>| {
        for (body, mut velocity, at) in &mut bodies {
            if (step.0 + body.number * 7).is_multiple_of(96) {
                velocity.linear = Vec3::new(-at.translation.x, -at.translation.y, 0.0).normalize_or_zero() * 3.0 + Vec3::Z * 4.0;
                velocity.angular = Vec3::new(1.0, 2.0, 0.5);
            }
        }
    });
    app.add_systems(First, |mut frames: ResMut<Frames>| frames.started = Some(Instant::now()));
    app.add_systems(Last, |mut frames: ResMut<Frames>| {
        let time = frames.started.map(|started| started.elapsed()).unwrap_or_default();
        frames.times.push(time);
    });
    let mut child = None;
    app.add_systems(Update, move |session: Res<Session>, peers: Query<(&Peer, &ConnectedClientStats)>, mut frames: ResMut<Frames>, time: Res<Time<Real>>, mut since: Local<Option<f32>>, mut alone: Local<f32>, mut exit: MessageWriter<AppExit>| {
        let mean = |times: &[Duration]| times.iter().map(Duration::as_secs_f64).sum::<f64>() / times.len().max(1) as f64 * 1000.0;
        if session.state != SessionState::Hosting {
            return;
        }
        if child.is_none() {
            // First without anybody.
            if time.elapsed_secs() < 6.0 {
                if time.elapsed_secs() < 3.0 {
                    frames.times.clear();
                }
                return;
            }
            *alone = mean(&frames.times) as f32;
            let program = std::env::current_exe().unwrap();
            child = Some(std::process::Command::new(program).args(std::env::args().skip(1)).args(["--as-clients", "--port", &session.port.to_string(), "--clients", &count.to_string(), "--seconds", &seconds.to_string()]).spawn().unwrap());
            return;
        }
        if peers.iter().filter(|(peer, _)| peer.ready).count() < count as usize {
            frames.times.clear();
            return;
        }
        let began = *since.get_or_insert(time.elapsed_secs());
        let passed = time.elapsed_secs() - began;
        if passed < 5.0 {
            frames.times.clear();
        }
        if passed > seconds as f32 - 2.0 {
            let mut times = frames.times.clone();
            times.sort();
            let sent: Vec<f64> = peers.iter().map(|(_, stats)| stats.sent_bps / 1000.0).collect();
            println!(
                "server: {bodies} bodies, {count} clients; frame {:.2} ms alone, {:.2} ms with clients, 99% {:.2} ms; to each client {:.1} kB/s, {:.0} ms there and back, {:.1}% lost",
                *alone,
                mean(&times),
                times[times.len() * 99 / 100].as_secs_f64() * 1000.0,
                sent.iter().sum::<f64>() / sent.len() as f64,
                peers.iter().map(|(_, stats)| stats.rtt * 1000.0).sum::<f64>() / sent.len() as f64,
                peers.iter().map(|(_, stats)| stats.packet_loss * 100.0).sum::<f64>() / sent.len() as f64,
            );
            if let Some(child) = &mut child {
                let _ = child.wait();
            }
            exit.write(AppExit::Success);
        }
    });
    app.run();
}

fn clients() {
    let (count, port, seconds) = (argument("--clients", 8), argument("--port", 7777), argument("--seconds", 20));
    let mut apps: Vec<App> = (0..count).map(|_| app()).collect();
    for app in &mut apps {
        app.insert_resource(SlowNetwork {
            delay_ms: argument("--delay", 0) as f32,
            jitter_ms: argument("--jitter", 0) as f32,
            lost_percent: argument("--lost", 0) as f32,
        });
        app.add_observer(|level: On<MatchLevel>, mut commands: Commands| commands.trigger(LevelReady { generation: level.generation }));
        app.finish();
        app.cleanup();
        app.world_mut().write_message(SessionRequest::Join(JoinOptions { address: format!("127.0.0.1:{port}"), ..default() }));
    }
    let began = Instant::now();
    let (mut spent, mut frames) = (Duration::ZERO, 0u32);
    let mut behind = Vec::new();
    while began.elapsed() < Duration::from_secs(seconds as u64 - 3) {
        let frame = Instant::now();
        for app in &mut apps {
            app.update();
        }
        spent += frame.elapsed();
        frames += 1;
        let clock = apps[0].world().resource::<NetClock>();
        if clock.is_synced() {
            behind.push(clock.heard as f64 - clock.shown);
        }
        std::thread::sleep(Duration::from_secs_f64(1.0 / 60.0).saturating_sub(frame.elapsed()));
    }
    for (index, app) in apps.iter_mut().enumerate().take(2) {
        let world = app.world_mut();
        let entities = world.query::<(&Body, &Transform, &Places)>().iter(world).count();
        let clock = *world.resource::<NetClock>();
        let step = *world.resource::<Step>();
        let session = world.resource::<Session>().clone();
        let received = world.resource::<ClientStats>().received_bps / 1000.0;
        println!("client {index}: {:?} {:?}, sees {entities} bodies, receives {received:.1} kB/s, clock ahead {} steps, jitter {:.2} steps, {}", session.state, *world.resource::<Role>(), step.since(clock.heard), clock.jitter, session.error);
    }
    behind.sort_by(f64::total_cmp);
    println!("clients: {:.2} ms a frame each; drawn {:.1} steps in the past (median)", spent.as_secs_f64() * 1000.0 / frames as f64 / count as f64, behind.get(behind.len() / 2).copied().unwrap_or_default());
}
