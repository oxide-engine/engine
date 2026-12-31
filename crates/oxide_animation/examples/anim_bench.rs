//! Cost and poses of the animation, without a window: many Mannequins with the
//! state machine of the Gameplay Demo, the real systems, a fixed time step.
//!
//! ```text
//! cargo run -p oxide_animation --example anim_bench -- [--characters 1,100,1000]
//!     [--frames 300] [--threads N] [--dump poses.bin] [--compare poses.bin]
//! ```
//!
//! `--dump` writes the local pose of every bone along a scripted scene (idle,
//! walk, run, jump, wave, hit); `--compare` plays the same scene and says how far
//! the bones are from the ones in the file, in the space of the model.

use bevy::animation::{AnimatedBy, AnimationPlayer};
use bevy::app::TaskPoolOptions;
use bevy::gltf::{Gltf, GltfNode, GltfPlugin};
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use oxide_animation::{Animator, AnimatorRuntime, OxideAnimationPlugin, skeleton::Skeleton};
use std::time::{Duration, Instant};

const GRAPH: &str = "characters/mannequin/player.oxanim";
const MODEL: &str = "characters/mannequin/Mannequin.glb";
const DT: f32 = 1.0 / 60.0;
/// Length of the scripted scene, in frames.
const SCENE: usize = 720;

fn app(threads: Option<usize>) -> App {
    let mut app = App::new();
    let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../games/gameplay_demo/Content");
    let pools = threads.map_or_else(TaskPoolOptions::default, TaskPoolOptions::with_num_threads);
    app.add_plugins((
        MinimalPlugins.set(TaskPoolPlugin { task_pool_options: pools }),
        AssetPlugin { file_path: content.to_string_lossy().into_owned(), ..default() },
        TransformPlugin,
    ));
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

fn skeleton(app: &mut App) -> Skeleton {
    let handle: Handle<Gltf> = app.world().resource::<AssetServer>().load(MODEL);
    let start = Instant::now();
    loop {
        app.update();
        let world = app.world();
        if let Some(gltf) = world.resource::<Assets<Gltf>>().get(&handle)
            && let Some(skeleton) = Skeleton::from_gltf(gltf, world.resource::<Assets<GltfNode>>())
        {
            // The clips and the nodes stay loaded with the handle.
            std::mem::forget(handle);
            return skeleton;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "{MODEL} does not load: {:?}", world.resource::<AssetServer>().load_state(&handle));
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A character: the entity with the `Animator`, and its bones as the glTF scene spawns them.
fn spawn(app: &mut App, skeleton: &Skeleton, at: Vec3) -> (Entity, Vec<Entity>) {
    let world = app.world_mut();
    let character = world.spawn((Animator::new(GRAPH), Transform::from_translation(at))).id();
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

fn wait_ready(app: &mut App, characters: &[Entity]) {
    let start = Instant::now();
    loop {
        app.update();
        let ready = characters.iter().all(|c| app.world().get::<AnimatorRuntime>(*c).is_some_and(|r| r.compiled.is_some()));
        if ready {
            return;
        }
        let error = app.world().get::<AnimatorRuntime>(characters[0]).and_then(|r| r.error.clone());
        assert!(start.elapsed() < Duration::from_secs(30), "the graph is not ready: {error:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// What the character does at a frame of the scene.
fn direct(animator: &mut Animator, frame: usize) {
    let t = frame as f32 * DT;
    let speed = match t {
        t if t < 1.0 => 0.0,
        t if t < 5.0 => (t - 1.0) * 1.2,
        t if t < 9.0 => 4.8,
        t => (4.8 - (t - 9.0) * 2.4).max(0.0),
    };
    animator.set_float("speed", speed);
    animator.set_bool("grounded", !(6.0..6.7).contains(&t));
    animator.set_bool("cheer", (3.0..5.0).contains(&t));
    if frame == 360 {
        animator.trigger("jump");
    }
    if frame == 500 {
        animator.trigger("hit");
    }
}

/// Position of every bone in the space of the model.
fn model_space(skeleton: &Skeleton, locals: &[Transform]) -> Vec<Vec3> {
    let mut globals: Vec<Transform> = Vec::with_capacity(locals.len());
    for (bone, local) in skeleton.bones.iter().zip(locals) {
        let global = bone.parent.map_or(*local, |p| globals[p].mul_transform(*local));
        globals.push(global);
    }
    globals.iter().map(|g| g.translation).collect()
}

fn scene_poses(app: &mut App, skeleton: &Skeleton) -> Vec<Vec<Transform>> {
    let (character, bones) = spawn(app, skeleton, Vec3::ZERO);
    // The state machine starts with the scene, not while the files load.
    app.world_mut().get_mut::<Animator>(character).unwrap().paused = true;
    wait_ready(app, &[character]);
    app.world_mut().get_mut::<Animator>(character).unwrap().paused = false;
    let mut out = Vec::new();
    for frame in 0..SCENE {
        direct(&mut app.world_mut().get_mut::<Animator>(character).unwrap(), frame);
        app.update();
        if frame % 4 == 0 {
            out.push(bones.iter().map(|b| *app.world().get::<Transform>(*b).unwrap()).collect());
        }
    }
    app.world_mut().entity_mut(character).despawn();
    out
}

fn write_poses(path: &str, poses: &[Vec<Transform>]) {
    let mut bytes = Vec::new();
    for t in poses.iter().flatten() {
        for x in t.translation.to_array().into_iter().chain(t.rotation.to_array()).chain(t.scale.to_array()) {
            bytes.extend_from_slice(&x.to_le_bytes());
        }
    }
    std::fs::write(path, bytes).expect("write the poses");
}

fn read_poses(path: &str, bones: usize) -> Vec<Vec<Transform>> {
    let bytes = std::fs::read(path).expect("read the poses");
    let floats: Vec<f32> = bytes.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect();
    let all: Vec<Transform> = floats
        .chunks_exact(10)
        .map(|c| Transform {
            translation: Vec3::new(c[0], c[1], c[2]),
            rotation: Quat::from_xyzw(c[3], c[4], c[5], c[6]),
            scale: Vec3::new(c[7], c[8], c[9]),
        })
        .collect();
    all.chunks_exact(bones).map(<[Transform]>::to_vec).collect()
}

fn compare(skeleton: &Skeleton, before: &[Vec<Transform>], now: &[Vec<Transform>]) {
    assert_eq!(before.len(), now.len(), "a different scene");
    let mut worst = (0.0f32, 0, 0);
    let (mut sum, mut count) = (0.0f64, 0u32);
    let mut worst_of_second = [0.0f32; SCENE / 60 + 1];
    for (frame, (a, b)) in before.iter().zip(now).enumerate() {
        for (bone, (p, q)) in model_space(skeleton, a).into_iter().zip(model_space(skeleton, b)).enumerate() {
            let d = p.distance(q);
            sum += f64::from(d);
            count += 1;
            let second = &mut worst_of_second[frame * 4 / 60];
            *second = second.max(d);
            if d > worst.0 {
                worst = (d, frame * 4, bone);
            }
        }
    }
    println!(
        "poses: mean difference {:.4} mm, worst {:.3} mm (frame {}, {})",
        sum / f64::from(count) * 1000.0,
        worst.0 * 1000.0,
        worst.1,
        skeleton.bones[worst.2].name
    );
    let seconds: Vec<String> = worst_of_second.iter().map(|d| format!("{:.2}", d * 1000.0)).collect();
    println!("worst of each second (mm): {}", seconds.join(" "));
}

/// Median time of a frame (µs) with `count` characters, each at its own speed.
fn cost(threads: Option<usize>, count: usize, frames: usize) -> f64 {
    let mut app = app(threads);
    let skeleton = skeleton(&mut app);
    let characters: Vec<Entity> = (0..count).map(|i| spawn(&mut app, &skeleton, Vec3::new((i % 40) as f32, (i / 40) as f32, 0.0)).0).collect();
    if count > 0 {
        wait_ready(&mut app, &characters);
    }
    for (i, c) in characters.iter().enumerate() {
        let mut animator = app.world_mut().get_mut::<Animator>(*c).unwrap();
        animator.set_float("speed", 0.3 + (i % 16) as f32 * 0.3);
        animator.set_bool("cheer", i % 4 == 0);
    }
    for _ in 0..30 {
        app.update();
    }
    let mut times: Vec<f64> = (0..frames)
        .map(|_| {
            let start = Instant::now();
            app.update();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let frames = value("--frames").and_then(|v| v.parse().ok()).unwrap_or(300);
    let threads: Option<usize> = value("--threads").and_then(|v| v.parse().ok());
    if let Some(path) = value("--dump") {
        let mut app = app(threads);
        let skeleton = skeleton(&mut app);
        let poses = scene_poses(&mut app, &skeleton);
        write_poses(&path, &poses);
        println!("{} poses of {} bones in {path}", poses.len(), skeleton.bones.len());
        return;
    }
    if let Some(path) = value("--compare") {
        let mut app = app(threads);
        let skeleton = skeleton(&mut app);
        let poses = scene_poses(&mut app, &skeleton);
        compare(&skeleton, &read_poses(&path, skeleton.bones.len()), &poses);
        let library = app.world().resource::<oxide_animation::AnimGraphLibrary>();
        for clip in &library.ready(GRAPH).expect("just used").clips {
            println!("{:>10}: {:.2} s, {:>4} KB as samples, {:>3} KB compressed", clip.name, clip.duration, clip.raw_bytes / 1024, clip.bytes / 1024);
        }
        return;
    }
    let counts = value("--characters").unwrap_or_else(|| "1,100,1000".to_owned());
    let empty = cost(threads, 0, frames);
    println!("empty app: {empty:.1} µs per frame");
    for count in counts.split(',').filter_map(|c| c.trim().parse::<usize>().ok()) {
        let time = cost(threads, count, frames) - empty;
        println!("{count:>5} characters: {time:>9.1} µs per frame, {:.2} µs each", time / count.max(1) as f64);
    }
}
