//! Motion matching on real movement, without a window: a character follows a script (stand,
//! walk, run, turn, go back, stop) and this says how soon it answers, how much its feet slide,
//! how often it jumps to another pose and what it costs.
//!
//! ```text
//! cargo run -p oxide_animation --example matching_bench -- --content <Content>
//!     --graph characters/hero/hero.oxanim [--body] [--walk 0.8] [--run 1.5] [--characters 1,50,200] [--trace out.csv]
//! ```
//!
//! With `--clip <name>` only that clip plays: how much the feet slide in what was recorded.
//! With `--body` the character is moved by the script, as a game does, and the clips follow;
//! without, by the clips (root motion). A graph without motion matching gets the parameter
//! `speed`, to compare.

use bevy::animation::{AnimatedBy, AnimationPlayer};
use bevy::gltf::{Gltf, GltfNode, GltfPlugin};
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use oxide_animation::matching::Steering;
use oxide_animation::retarget::{Humanoid, Role, Side};
use oxide_animation::{Animator, AnimatorRuntime, OxideAnimationPlugin, RootMotionMode, skeleton::Skeleton};
use std::time::{Duration, Instant};

const DT: f32 = 1.0 / 60.0;
#[derive(Clone, Copy)]
enum Pace {
    Stand,
    Walk,
    Run,
}
use Pace::{Run as RUN, Stand as STAND, Walk as WALK};

/// The speeds of the script, which the recordings have to know: metres per second.
static SPEEDS: std::sync::OnceLock<(f32, f32)> = std::sync::OnceLock::new();

impl Pace {
    fn speed(self) -> f32 {
        let (walk, run) = SPEEDS.get().copied().unwrap_or((0.8, 1.5));
        match self {
            STAND => 0.0,
            WALK => walk,
            RUN => run,
        }
    }
}

/// Seconds, then what is wanted from there on: how fast, and to where in degrees of the world.
const SCRIPT: [(f32, Pace, f32); 12] = [
    (0.0, STAND, 0.0),
    (1.5, WALK, 0.0),
    (5.0, WALK, 90.0),
    (8.0, RUN, 90.0),
    (12.0, RUN, 180.0),
    (15.0, STAND, 180.0),
    (17.0, RUN, 0.0),
    (20.0, WALK, 45.0),
    (23.0, WALK, -135.0),
    (26.0, STAND, -135.0),
    (28.0, WALK, -45.0),
    (31.0, STAND, -45.0),
];
const END: f32 = 33.0;

struct Args(Vec<String>);

impl Args {
    fn value(&self, name: &str) -> Option<&str> {
        self.0.iter().position(|a| a == name).and_then(|i| self.0.get(i + 1)).map(String::as_str)
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|a| a == name)
    }
}

fn app(content: &str) -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin { file_path: content.to_owned(), ..default() }, TransformPlugin));
    app.init_asset::<Image>()
        .init_asset::<Mesh>()
        .init_asset::<StandardMaterial>()
        .init_asset::<bevy::mesh::skinning::SkinnedMeshInverseBindposes>()
        .init_asset::<bevy::world_serialization::WorldAsset>()
        .add_plugins(GltfPlugin::default())
        .add_plugins(OxideAnimationPlugin)
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(DT)));
    app.finish();
    app.cleanup();
    app
}

fn skeleton(app: &mut App, model: &str) -> Skeleton {
    let handle: Handle<Gltf> = app.world().resource::<AssetServer>().load(model.to_owned());
    let start = Instant::now();
    loop {
        app.update();
        let world = app.world();
        if let Some(gltf) = world.resource::<Assets<Gltf>>().get(&handle)
            && let Some(skeleton) = Skeleton::from_gltf(gltf, world.resource::<Assets<GltfNode>>())
        {
            std::mem::forget(handle);
            return skeleton;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "{model} does not load");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn spawn(app: &mut App, skeleton: &Skeleton, graph: &str, root_motion: RootMotionMode) -> (Entity, Vec<Entity>) {
    let world = app.world_mut();
    let character = world.spawn((Animator { root_motion, ..Animator::new(graph) }, Transform::default())).id();
    let mut bones: Vec<Entity> = Vec::new();
    let mut player = None;
    for bone in &skeleton.bones {
        let parent = bone.parent.map_or(character, |p| bones[p]);
        let mut e = world.spawn((Name::new(bone.name.clone()), bone.rest, bone.target, ChildOf(parent)));
        let id = e.id();
        if bone.parent.is_none() && player.is_none() {
            e.insert(AnimationPlayer::default());
            player = Some(id);
        }
        e.insert(AnimatedBy(player.unwrap_or(id)));
        bones.push(id);
    }
    (character, bones)
}

fn wait_ready(app: &mut App, characters: &[Entity]) -> Duration {
    let start = Instant::now();
    loop {
        app.update();
        if characters.iter().all(|c| app.world().get::<AnimatorRuntime>(*c).is_some_and(|r| r.compiled.is_some())) {
            return start.elapsed();
        }
        let error = app.world().get::<AnimatorRuntime>(characters[0]).and_then(|r| r.error.clone());
        assert!(error.is_none() && start.elapsed() < Duration::from_secs(120), "the graph is not ready: {error:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wrapped(angle: f32) -> f32 {
    (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

/// The body of the character: where a game would take it.
#[derive(Default)]
struct Body {
    /// How fast it goes, and how fast it is wanted to go by now.
    velocity: Vec2,
    wished: Vec2,
    yaw: f32,
    turning: f32,
}

fn wish(t: f32) -> (usize, Vec2, f32) {
    let step = SCRIPT.iter().rposition(|(at, ..)| *at <= t).unwrap_or(0);
    let (_, pace, degrees) = SCRIPT[step];
    let speed = pace.speed();
    (step, Vec2::from_angle(degrees.to_radians()) * speed, degrees.to_radians())
}

fn steering(body: &Body, wanted: Vec2, direction: f32) -> Steering {
    let own = |v: Vec2| Vec2::from_angle(-body.yaw).rotate(v);
    Steering {
        velocity: own(body.wished),
        wanted_velocity: own(wanted),
        turning: body.turning,
        wanted_turn: if wanted.length() > 0.1 { wrapped(direction - body.yaw) } else { 0.0 },
        velocity_halflife: 0.2,
        turn_halflife: 0.15,
    }
}

fn play(content: &str, graph: &str, model: &str, by_body: bool, trace: Option<&str>, clip: Option<&str>) {
    let mut app = app(content);
    let skeleton = skeleton(&mut app, model);
    let mode = if by_body { RootMotionMode::Ignore } else { RootMotionMode::Apply };
    let (character, bones) = spawn(&mut app, &skeleton, graph, mode);
    let loading = wait_ready(&mut app, &[character]);
    {
        let compiled = app.world().get::<AnimatorRuntime>(character).unwrap().compiled.clone().unwrap();
        println!("ready in {:.2} s: {} clips, {} KB", loading.as_secs_f32(), compiled.clips.len(), compiled.clips.iter().map(|c| c.bytes).sum::<usize>() / 1024);
        for set in &compiled.program.sets {
            println!("set \"{}\": {} poses, {:.0} s, {} KB", set.name, set.rows(), set.seconds(), set.bytes() / 1024);
            for stretch in &set.stretches {
                let mut speeds: Vec<f32> = stretch.rows.clone().map(|row| set.speed_of(row)).collect();
                speeds.sort_by(f32::total_cmp);
                let at = |part: f32| speeds[(speeds.len() as f32 * part) as usize];
                println!("  {}: {:.2} to {:.2} m/s, {:.2} at the median", compiled.clips[stretch.clip].name, at(0.05), at(0.95), at(0.5));
            }
        }
    }
    if clip.is_some() {
        assert!(oxide_animation::animator::preview_clip(&mut app.world_mut().get_mut::<AnimatorRuntime>(character).unwrap(), clip), "there is no such clip");
    }
    let humanoid = Humanoid::detect(&skeleton);
    let toes: Vec<Entity> = [Side::Left, Side::Right].iter().filter_map(|s| humanoid.limb(Role::Toes(*s)).or(humanoid.limb(Role::Foot(*s)))).map(|b| bones[b]).collect();
    let mut body = Body::default();
    let mut before: Vec<Vec3> = Vec::new();
    let mut slides: Vec<f32> = Vec::new();
    let mut answers: Vec<Option<(f32, f32)>> = vec![None; SCRIPT.len()];
    let mut csv = String::from("t,x,y,yaw,speed,wanted,clip,time,cost,stay\n");
    let mut last = Transform::default();
    for frame in 0..(END / DT) as usize {
        let t = frame as f32 * DT;
        let (step, wanted, direction) = wish(t);
        if by_body {
            // What a character controller does, softened as a person is.
            let before = body.yaw;
            body.velocity = body.velocity.lerp(wanted, 1.0 - (-DT / 0.2f32).exp());
            body.wished = body.velocity;
            if wanted.length() > 0.1 {
                body.yaw += wrapped(direction - body.yaw) * (1.0 - (-DT * 6.0).exp());
            }
            body.turning = wrapped(body.yaw - before) / DT;
            let mut place = app.world_mut().get_mut::<Transform>(character).unwrap();
            place.translation += (body.velocity * DT).extend(0.0);
            place.rotation = Quat::from_rotation_z(body.yaw);
        } else if wanted.length() > 0.1 && clip.is_none() {
            // What the controllers of the engine leave to themselves.
            let rate = 12.0 * 0.2;
            let turn = wrapped(direction - body.yaw) * (1.0 - (-DT * rate).exp());
            app.world_mut().get_mut::<Transform>(character).unwrap().rotate_z(turn);
        }
        {
            let steering = steering(&body, wanted, direction);
            let world = app.world_mut();
            world.get_mut::<AnimatorRuntime>(character).unwrap().state.steering = steering;
            world.get_mut::<Animator>(character).unwrap().set_float("speed", body.velocity.length());
        }
        app.update();
        let world = app.world();
        let place = *world.get::<Transform>(character).unwrap();
        if !by_body {
            let yaw = oxide_animation::curves::yaw_of(place.rotation);
            body.velocity = (place.translation - last.translation).truncate() / DT;
            body.wished = oxide_animation::matching::follow_wish(body.wished, body.velocity, wanted, 0.2, DT);
            body.turning = wrapped(yaw - body.yaw) / DT;
            body.yaw = yaw;
        }
        last = place;
        let now: Vec<Vec3> = toes.iter().map(|b| world.get::<GlobalTransform>(*b).unwrap().translation()).collect();
        if t > 0.5 {
            if let Some(slowest) = before.iter().zip(&now).map(|(a, b)| (b - a).truncate().length() / DT).min_by(f32::total_cmp) {
                slides.push(slowest);
            }
        }
        before = now;
        // How long until it does what was asked: the speed within 20%, the way within 15°.
        let since = t - SCRIPT[step].0;
        let near_speed = (body.velocity.length() - wanted.length()).abs() < 0.2 * wanted.length().max(0.75);
        let near_way = wanted.length() < 0.1 || wrapped(body.velocity.to_angle() - direction).abs() < 0.26;
        if answers[step].is_none() && near_speed && near_way {
            answers[step] = Some((since, t));
        }
        if trace.is_some() {
            let runtime = world.get::<AnimatorRuntime>(character).unwrap();
            let compiled = runtime.compiled.as_ref().unwrap();
            let mut row = (String::new(), 0.0, 0.0, 0.0);
            runtime.state.graph.for_each_match(&compiled.program.graph, &mut |_, _, state| {
                if let Some((clip, cursor)) = state.playing {
                    row = (compiled.clips[clip].name.clone(), cursor.time, state.last.cost, state.last.stay);
                }
            });
            csv += &format!(
                "{t:.3},{:.3},{:.3},{:.1},{:.2},{:.2},{},{:.2},{:.2},{:.2}\n",
                place.translation.x,
                place.translation.y,
                body.yaw.to_degrees(),
                body.velocity.length(),
                wanted.length(),
                row.0,
                row.1,
                row.2,
                row.3
            );
        }
    }
    if let Some(path) = trace {
        std::fs::write(path, csv).expect("write the trace");
    }
    // Whoever walks has always a foot that stays where it is: the slower of the two.
    slides.sort_by(f32::total_cmp);
    let at = |part: f32| slides[(slides.len() as f32 * part) as usize] * 100.0;
    println!(
        "the foot that carries slides {:.1} cm/s on average, {:.1} at the median, {:.1} at the 90th percentile",
        slides.iter().sum::<f32>() / slides.len() as f32 * 100.0,
        at(0.5),
        at(0.9)
    );
    if clip.is_some() {
        return;
    }
    let answers: Vec<String> =
        SCRIPT.iter().zip(&answers).map(|((_, pace, way), a)| format!("{} m/s {way}°: {}", pace.speed(), a.map_or("never".into(), |(s, _)| format!("{s:.2} s")))).collect();
    println!("answers: {}", answers.join(", "));
    let runtime = app.world().get::<AnimatorRuntime>(character).unwrap();
    let program = &runtime.compiled.as_ref().unwrap().program;
    runtime.state.graph.for_each_match(&program.graph, &mut |name, _, state| {
        println!("{name}: {} searches, {} jumps ({:.1} a second)", state.last.searches, state.last.jumps, state.last.jumps as f32 / END);
    });
}

fn cost(content: &str, graph: &str, model: &str, count: usize) -> f64 {
    let mut app = app(content);
    let skeleton = skeleton(&mut app, model);
    let characters: Vec<Entity> = (0..count).map(|_| spawn(&mut app, &skeleton, graph, RootMotionMode::Apply).0).collect();
    if count > 0 {
        wait_ready(&mut app, &characters);
    }
    let mut times: Vec<f64> = (0..400)
        .map(|frame| {
            for (i, c) in characters.iter().enumerate() {
                let (_, wanted, direction) = wish((frame as f32 * DT + i as f32 * 0.37) % END);
                let mut runtime = app.world_mut().get_mut::<AnimatorRuntime>(*c).unwrap();
                let velocity = Vec2::new(runtime.root_velocity.length(), 0.0);
                runtime.state.steering = steering(&Body { velocity, wished: velocity, ..default() }, wanted, direction * 0.2);
                app.world_mut().get_mut::<Animator>(*c).unwrap().set_float("speed", wanted.length());
            }
            let start = Instant::now();
            app.update();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

fn main() {
    let args = Args(std::env::args().skip(1).collect());
    let content = args.value("--content").expect("--content <folder>").to_owned();
    let graph = args.value("--graph").expect("--graph <path in Content>").to_owned();
    let speed = |name: &str, or: f32| args.value(name).and_then(|v| v.parse().ok()).unwrap_or(or);
    let _ = SPEEDS.set((speed("--walk", 0.8), speed("--run", 1.5)));
    let text = std::fs::read_to_string(std::path::Path::new(&content).join(&graph)).expect("read the graph");
    let model = oxide_protocol::animation::AnimGraphDef::from_ron(&text).expect("the graph").model;
    if let Some(counts) = args.value("--characters") {
        let empty = cost(&content, &graph, &model, 0);
        for count in counts.split(',').filter_map(|c| c.trim().parse::<usize>().ok()) {
            let time = cost(&content, &graph, &model, count) - empty;
            println!("{count:>5} characters: {time:>9.1} µs per frame, {:.2} µs each", time / count.max(1) as f64);
        }
        return;
    }
    play(&content, &graph, &model, args.has("--body"), args.value("--trace"), args.value("--clip"));
}
