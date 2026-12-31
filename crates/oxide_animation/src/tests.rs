//! Tests with the Bevy app: skeleton built as the glTF loader would build it
//! (same `AnimationTargetId`s), compiled graph, real systems.

use crate::compile::{Sources, compile};
use crate::curves::TransformFields;
use crate::library::{AnimGraphLibrary, GraphEntry, GraphStatus};
use crate::{AnimNotify, Animator, AnimatorRuntime, OxideAnimationPlugin};
use bevy::animation::animation_curves::AnimatableCurve;
use bevy::animation::{AnimatedBy, AnimationClip, AnimationPlayer, AnimationTargetId, VariableCurve};
use bevy::curve::{ConstantCurve, Interval, UnevenSampleAutoCurve};
use bevy::gltf::{Gltf, GltfNode};
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use oxide_protocol::animation::*;
use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;
use std::time::Duration;

const BONES: [(&str, Option<usize>, [f32; 3]); 11] = [
    ("Armature", None, [0.0; 3]),
    ("root", Some(0), [0.0; 3]),
    ("hips", Some(1), [0.0, 0.0, 1.0]),
    ("spine", Some(2), [0.0, 0.0, 0.3]),
    ("Head", Some(3), [0.0, 0.0, 0.5]),
    ("thigh_l", Some(2), [0.0, -0.15, 0.0]),
    ("calf_l", Some(5), [0.0, 0.0, -0.45]),
    ("foot_l", Some(6), [0.0, 0.0, -0.45]),
    ("thigh_r", Some(2), [0.0, 0.15, 0.0]),
    ("calf_r", Some(8), [0.0, 0.0, -0.45]),
    ("foot_r", Some(9), [0.0, 0.0, -0.45]),
];

fn path_of(index: usize) -> Vec<Name> {
    let mut path = Vec::new();
    let mut cursor = Some(index);
    while let Some(i) = cursor {
        path.push(Name::new(BONES[i].0));
        cursor = BONES[i].1;
    }
    path.reverse();
    path
}

fn target(index: usize) -> AnimationTargetId {
    AnimationTargetId::from_names(path_of(index).iter())
}

fn def() -> AnimGraphDef {
    let clip = |name: &str, src: &str| ClipDef { name: name.into(), source: format!("m.glb#{src}"), ..Default::default() };
    let mut walk = clip("walk", "Walk");
    walk.root_motion = true;
    walk.events = vec![EventDef { time: 0.05, name: "step".into(), sound: String::new() }];
    AnimGraphDef {
        model: "m.glb".into(),
        root_bone: "root".into(),
        parameters: vec![ParamDef { name: "speed".into(), default: ParamValue::Float(0.0) }, ParamDef { name: "wave".into(), default: ParamValue::Bool(false) }],
        clips: vec![clip("idle", "Idle"), walk, clip("wave", "Wave")],
        motion_sets: Vec::new(),
        graph: PoseGraph {
            nodes: vec![
                node(
                    "Base",
                    NodeKind::StateMachine(StateMachineDef {
                        default_state: "Move".into(),
                        states: vec![StateDef {
                            name: "Move".into(),
                            motion: Motion::BlendSpace1D { param: "speed".into(), points: vec![(0.0, "idle".into()), (1.0, "walk".into())] },
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                ),
                node("Wave", NodeKind::Play(PlayDef { motion: Motion::Clip("wave".into()), ..Default::default() })),
                node("Head", NodeKind::Blend(BlendDef { base: "Base".into(), pose: "Wave".into(), weight_by: "wave".into(), fade: 0.0, mask: vec!["Head".into()], ..Default::default() })),
            ],
            output: "Head".into(),
            ..Default::default()
        },
    }
}

fn node(name: &str, node: NodeKind) -> PoseNode {
    PoseNode { name: name.into(), at: None, node }
}

/// A clip with: translation of the root bone from `root_from` to `root_to`,
/// rotation of the spine and (optionally) of the head.
fn clip(fields: &TransformFields, root_to: Vec3, spine: Quat, head: Option<Quat>) -> AnimationClip {
    let mut clip = AnimationClip::default();
    clip.add_variable_curve_to_target(target(1), translation(fields, vec![(0.0, Vec3::ZERO), (1.0, root_to)]));
    clip.add_variable_curve_to_target(target(1), turn(fields, vec![(0.0, Quat::IDENTITY), (1.0, Quat::IDENTITY)]));
    clip.add_variable_curve_to_target(target(2), translation(fields, vec![(0.0, Vec3::Z), (1.0, Vec3::Z)]));
    clip.add_variable_curve_to_target(target(3), turn(fields, vec![(0.0, spine), (1.0, spine)]));
    let head = head.unwrap_or(Quat::IDENTITY);
    clip.add_variable_curve_to_target(target(4), turn(fields, vec![(0.0, head), (1.0, head)]));
    // The legs too, as in real clips: the IK starts again from the pose of the clip every frame.
    for bone in 5..BONES.len() {
        clip.add_variable_curve_to_target(target(bone), turn(fields, vec![(0.0, Quat::IDENTITY), (1.0, Quat::IDENTITY)]));
    }
    clip
}

/// The root bone turns a quarter to the right in a second.
fn turning(fields: &TransformFields) -> AnimationClip {
    let mut clip = AnimationClip::default();
    clip.add_variable_curve_to_target(target(1), turn(fields, (0..=20).map(|k| (k as f32 / 20.0, Quat::from_rotation_z(FRAC_PI_2 * k as f32 / 20.0))).collect()));
    clip
}

/// A single key, as in the pose that many libraries of clips start with.
fn still(fields: &TransformFields) -> AnimationClip {
    let mut clip = AnimationClip::default();
    clip.add_variable_curve_to_target(target(3), VariableCurve::new(AnimatableCurve::new(fields.rotation.clone(), ConstantCurve::new(Interval::EVERYWHERE, Quat::from_rotation_x(0.7)))));
    clip
}

fn app() -> (App, Entity, Vec<Entity>) {
    app_with(&def())
}

fn app_with(def: &AnimGraphDef) -> (App, Entity, Vec<Entity>) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), TransformPlugin, OxideAnimationPlugin));
    app.init_asset::<Gltf>().init_asset::<GltfNode>();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(100)));

    // Nodes and clips, as the glTF loader would give them.
    let fields = TransformFields::default();
    let world = app.world_mut();
    let mut node_handles: Vec<Handle<GltfNode>> = Vec::new();
    {
        let mut nodes = world.resource_mut::<Assets<GltfNode>>();
        let mut ids = Vec::new();
        for _ in BONES {
            ids.push(nodes.reserve_handle());
        }
        for (i, (name, _, t)) in BONES.iter().enumerate() {
            let children = BONES.iter().enumerate().filter(|(_, b)| b.1 == Some(i)).map(|(c, _)| ids[c].clone()).collect();
            let node = GltfNode {
                index: i,
                name: (*name).to_owned(),
                children,
                mesh: None,
                skin: None,
                transform: Transform::from_translation(Vec3::from_array(*t)),
                is_animation_root: i == 0,
                extras: None,
            };
            nodes.insert(&ids[i], node).unwrap();
        }
        node_handles.extend(ids);
    }
    let clips: Vec<Handle<AnimationClip>> = {
        let mut clips = world.resource_mut::<Assets<AnimationClip>>();
        vec![
            clips.add(clip(&fields, Vec3::ZERO, Quat::from_rotation_x(0.2), None)),
            clips.add(clip(&fields, Vec3::X, Quat::from_rotation_x(-0.2), None)),
            clips.add(clip(&fields, Vec3::ZERO, Quat::IDENTITY, Some(Quat::from_rotation_z(0.5)))),
            clips.add(turning(&fields)),
            clips.add(still(&fields)),
        ]
    };
    let gltf = Gltf {
        scenes: Vec::new(),
        named_scenes: Default::default(),
        meshes: Vec::new(),
        named_meshes: Default::default(),
        materials: Vec::new(),
        named_materials: Default::default(),
        nodes: node_handles,
        named_nodes: Default::default(),
        skins: Vec::new(),
        named_skins: Default::default(),
        default_scene: None,
        animations: clips.clone(),
        named_animations: [("Idle".into(), clips[0].clone()), ("Walk".into(), clips[1].clone()), ("Wave".into(), clips[2].clone()), ("Turn".into(), clips[3].clone()), ("Still".into(), clips[4].clone())].into_iter().collect(),
        source: None,
    };
    let compiled = {
        let sources = Sources { gltfs: [("m.glb".to_owned(), &gltf)].into_iter().collect(), nodes: world.resource::<Assets<GltfNode>>() };
        compile("test.oxanim", def, &sources, world.resource::<Assets<AnimationClip>>(), 1).expect("compilation")
    };
    world.resource_mut::<AnimGraphLibrary>().entries.insert(
        "test.oxanim".into(),
        GraphEntry { asset: None, gltfs: Vec::new(), given: None, status: GraphStatus::Ready, compiled: Some(Arc::new(compiled)), dirty: false, last_used: 0 },
    );

    // Entities: the character with the Animator and the skeleton below it.
    let character = world.spawn((Animator::new("test.oxanim"), Transform::default())).id();
    let mut bones: Vec<Entity> = Vec::new();
    for (i, (name, parent, t)) in BONES.iter().enumerate() {
        let parent = parent.map_or(character, |p| bones[p]);
        let player = bones.first().copied();
        let mut e = world.spawn((Name::new(*name), Transform::from_translation(Vec3::from_array(*t)), target(i), ChildOf(parent)));
        if i == 0 {
            e.insert(AnimationPlayer::default());
        }
        let id = e.id();
        world.entity_mut(id).insert(AnimatedBy(player.unwrap_or(id)));
        bones.push(id);
    }
    (app, character, bones)
}

/// A curve on a bone, as the glTF loader makes it.
fn translation(fields: &TransformFields, samples: Vec<(f32, Vec3)>) -> VariableCurve {
    VariableCurve::new(AnimatableCurve::new(fields.translation.clone(), UnevenSampleAutoCurve::new(samples).unwrap()))
}

fn turn(fields: &TransformFields, samples: Vec<(f32, Quat)>) -> VariableCurve {
    VariableCurve::new(AnimatableCurve::new(fields.rotation.clone(), UnevenSampleAutoCurve::new(samples).unwrap()))
}

fn rotation(app: &App, e: Entity) -> Quat {
    app.world().get::<Transform>(e).unwrap().rotation
}

#[test]
fn blend_space_root_motion_masks_and_events() {
    let (mut app, character, bones) = app();
    for _ in 0..4 {
        app.update();
    }
    assert!(app.world().get::<AnimatorRuntime>(character).unwrap().compiled.is_some(), "linked to the graph");
    assert!(rotation(&app, bones[3]).angle_between(Quat::from_rotation_x(0.2)) < 1e-3, "idle on the spine: {:?}", rotation(&app, bones[3]));

    // Walk: the spine follows the clip, the root bone stays still and the entity
    // moves forward with the root motion (1 m/s).
    app.world_mut().get_mut::<Animator>(character).unwrap().set_float("speed", 1.0);
    let start = app.world().get::<Transform>(character).unwrap().translation;
    let mut steps = 0;
    // The blend space phase is at 0.3 (1 s idle for three updates after
    // linking): 8 steps take the walk from 0.4 to 1.1,
    // through the event at 0.05.
    for _ in 0..8 {
        app.update();
        let mut reader = app.world_mut().resource_mut::<Messages<AnimNotify>>();
        steps += reader.drain().filter(|n| n.name == "step").count();
    }
    assert!(rotation(&app, bones[3]).angle_between(Quat::from_rotation_x(-0.2)) < 1e-3);
    let root = app.world().get::<Transform>(bones[1]).unwrap().translation;
    assert!(root.length() < 1e-5, "root motion removed from the pose: {root}");
    let moved = app.world().get::<Transform>(character).unwrap().translation - start;
    assert!((moved.x - 0.8).abs() < 0.06 && moved.y.abs() < 1e-4 && moved.z.abs() < 1e-4, "8 steps of 0.1 s at 1 m/s: {moved}");
    assert_eq!(steps, 1, "one step in the cycle");

    // The head layer: only the head changes.
    app.world_mut().get_mut::<Animator>(character).unwrap().set_bool("wave", true);
    for _ in 0..2 {
        app.update();
    }
    assert!(rotation(&app, bones[4]).angle_between(Quat::from_rotation_z(0.5)) < 1e-2, "head: {:?}", rotation(&app, bones[4]));
    assert!(rotation(&app, bones[3]).angle_between(Quat::from_rotation_x(-0.2)) < 1e-3, "spine outside the mask");
}

/// With a step under the left foot, that foot goes up along Z by the height of
/// the step, the knee bends towards the front (+X) and the other leg stays.
#[cfg(feature = "physics")]
#[test]
fn foot_ik_raises_the_foot_on_a_step() {
    use oxide_physics::{Collider, OxidePhysicsPlugin, RigidBody};
    let mut def = def();
    let legs = ["l", "r"].map(|side| LegDef { thigh: format!("thigh_{side}"), calf: format!("calf_{side}"), foot: format!("foot_{side}") }).to_vec();
    def.graph.nodes.push(node("Feet", NodeKind::FootIk(FootIkDef { pose: "Head".into(), pelvis: "hips".into(), legs, ..Default::default() })));
    def.graph.output = "Feet".into();
    let (mut app, _, bones) = app_with(&def);
    app.add_plugins(OxidePhysicsPlugin);
    let world = app.world_mut();
    world.spawn((RigidBody::Static, Collider::Cuboid { size: Vec3::new(10.0, 10.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
    world.spawn((RigidBody::Static, Collider::Cuboid { size: Vec3::new(0.4, 0.2, 0.2) }, Transform::from_xyz(0.0, -0.15, 0.1)));
    for _ in 0..20 {
        app.update();
    }
    let at = |bone: usize| app.world().get::<GlobalTransform>(bones[bone]).unwrap().translation();
    let (knee, foot) = (at(6), at(7));
    assert!(foot.abs_diff_eq(Vec3::new(0.0, -0.15, 0.3), 0.01), "left foot on the step: {foot}");
    assert!(knee.x > 0.05, "the knee bends forward: {knee}");
    assert!(at(10).abs_diff_eq(Vec3::new(0.0, 0.15, 0.1), 0.01), "right foot on the floor: {}", at(10));
}

/// A clip that turns a character turns it by all it says, however often it is drawn between
/// two steps of the physics.
#[cfg(feature = "physics")]
#[test]
fn a_clip_turns_a_character_controller() {
    use oxide_physics::{CharacterController, Collider, OxidePhysicsPlugin, RigidBody};
    for fps in [30.0, 60.0, 144.0, 240.0] {
        let mut def = def();
        def.clips.push(ClipDef { name: "turn".into(), source: "m.glb#Turn".into(), looping: false, root_motion: true, ..Default::default() });
        def.graph = PoseGraph { nodes: vec![node("Turn", NodeKind::Play(PlayDef { motion: Motion::Clip("turn".into()), ..Default::default() }))], output: "Turn".into(), ..Default::default() };
        let (mut app, character, _) = app_with(&def);
        app.add_plugins(OxidePhysicsPlugin).insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / fps)));
        app.world_mut().spawn((RigidBody::Static, Collider::Cuboid { size: Vec3::new(10.0, 10.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
        app.world_mut().entity_mut(character).insert((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 0.95)));
        for _ in 0..(1.5 * fps) as usize {
            app.update();
        }
        let yaw = crate::curves::yaw_of(rotation(&app, character)).to_degrees();
        assert!((yaw - 90.0).abs() < 3.0, "{fps} fps: {yaw}");
    }
}

/// The feet of who stands on a platform that moves stay under the body, and are not left
/// behind and taken back all the way.
#[cfg(feature = "physics")]
#[test]
fn a_platform_takes_the_feet_along() {
    use oxide_physics::{CharacterController, Collider, OxidePhysicsPlugin, PhysicsSystems, RigidBody};
    #[derive(Component)]
    struct Platform;
    let mut def = def();
    let legs = ["l", "r"].map(|side| LegDef { thigh: format!("thigh_{side}"), calf: format!("calf_{side}"), foot: format!("foot_{side}") }).to_vec();
    def.graph.nodes.push(node("Feet", NodeKind::FootIk(FootIkDef { pose: "Head".into(), pelvis: "hips".into(), legs, ..Default::default() })));
    def.graph.output = "Feet".into();
    let (mut app, character, bones) = app_with(&def);
    app.add_plugins(OxidePhysicsPlugin).insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 144.0)));
    app.add_systems(
        FixedUpdate,
        (|time: Res<Time>, mut platforms: Query<&mut Transform, With<Platform>>| platforms.iter_mut().for_each(|mut t| t.translation.x += 2.0 * time.delta_secs())).before(PhysicsSystems),
    );
    app.world_mut().spawn((Platform, RigidBody::Kinematic, Collider::Cuboid { size: Vec3::new(4.0, 4.0, 1.0) }, Transform::from_xyz(0.0, 0.0, -0.5)));
    app.world_mut().entity_mut(character).insert((CharacterController::default(), Transform::from_xyz(0.0, 0.0, 0.95)));
    let at = |app: &App, e: Entity| app.world().get::<GlobalTransform>(e).unwrap().translation();
    let mut farthest: f32 = 0.0;
    for frame in 0..432 {
        app.update();
        if frame > 144 {
            farthest = farthest.max((at(&app, bones[7]) - at(&app, character)).x.abs());
        }
    }
    assert!(at(&app, character).x > 4.0, "it is taken along: {}", at(&app, character));
    assert!(farthest < 0.01, "{farthest} m from under the body");
}

#[test]
fn a_clip_with_a_single_key_is_a_pose() {
    let mut def = def();
    def.clips.push(ClipDef { name: "still".into(), source: "m.glb#Still".into(), ..Default::default() });
    def.graph = PoseGraph { nodes: vec![node("Still", NodeKind::Play(PlayDef { motion: Motion::Clip("still".into()), ..Default::default() }))], output: "Still".into(), ..Default::default() };
    let (mut app, _, bones) = app_with(&def);
    for _ in 0..5 {
        app.update();
    }
    assert!(rotation(&app, bones[3]).angle_between(Quat::from_rotation_x(0.7)) < 1e-3);
}

/// The clips a glTF animates with sparse keys, played by the real systems, give
/// the pose Bevy reads from the same curves.
#[test]
fn the_pose_is_the_one_of_the_curves() {
    let (mut app, character, bones) = app();
    app.world_mut().get_mut::<Animator>(character).unwrap().set_float("speed", 0.5);
    for _ in 0..5 {
        app.update();
    }
    // Halfway between idle (0.2) and walk (−0.2) around X.
    assert!(rotation(&app, bones[3]).angle_between(Quat::IDENTITY) < 1e-3);
    let runtime = app.world().get::<AnimatorRuntime>(character).unwrap();
    assert_eq!(runtime.pose.bones.len(), BONES.len());
    let compiled = runtime.compiled.as_ref().unwrap();
    assert!(!compiled.animated[0] && compiled.animated[1], "the armature is not animated: its transform stays the one it has");
    assert!(compiled.clips.iter().all(|clip| clip.bytes > 0 && clip.bytes < clip.raw_bytes));
}

#[test]
fn systems_have_no_access_conflicts() {
    let mut world = World::new();
    IntoSystem::into_system(crate::animator::update_animators).initialize(&mut world);
    IntoSystem::into_system(crate::animator::evaluate_poses).initialize(&mut world);
    IntoSystem::into_system(crate::animator::apply_root_motion).initialize(&mut world);
    IntoSystem::into_system(crate::library::drive_library).initialize(&mut world);
}

/// The graph of a character that looks at an object and holds its hand on a point.
#[test]
fn targets_come_from_the_game() {
    let mut def = def();
    def.parameters.push(ParamDef { name: "eyes".into(), default: ParamValue::Target });
    let look = LookAtDef { pose: "Head".into(), target: "eyes".into(), bones: vec![("Head".into(), 1.0)], smoothing: 0.0, max_angle: 90.0, ..Default::default() };
    def.graph.nodes.push(node("Look", NodeKind::LookAt(look)));
    def.graph.output = "Look".into();
    let (mut app, character, bones) = app_with(&def);
    let ball = app.world_mut().spawn((Transform::from_xyz(5.0, 5.0, 1.8), GlobalTransform::default())).id();
    let mut front = |set: &dyn Fn(&mut Animator)| {
        set(&mut app.world_mut().get_mut::<Animator>(character).unwrap());
        for _ in 0..4 {
            app.update();
        }
        let head = app.world().get::<GlobalTransform>(bones[4]).unwrap();
        let front = head.rotation() * oxide_axes::FORWARD;
        front.y.atan2(front.x).to_degrees()
    };
    assert!(front(&|_| {}).abs() < 0.5, "nothing to look at");
    let at_the_ball = front(&|a| a.set_entity("eyes", Some(ball)));
    assert!((at_the_ball - 45.0).abs() < 3.0, "{at_the_ball}");
    let at_the_point = front(&|a| a.set_point("eyes", Vec3::new(5.0, -5.0, 1.8)));
    assert!((at_the_point + 45.0).abs() < 3.0, "{at_the_point}");
    assert!(front(&|a| a.set_entity("eyes", None)).abs() < 0.5, "it lets go");
}
