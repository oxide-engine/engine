//! Prove con l'app di Bevy: scheletro costruito come lo costruirebbe il loader
//! glTF (stessi `AnimationTargetId`), grafo compilato, sistemi veri.

use crate::compile::{Sources, compile};
use crate::curves::TransformFields;
use crate::library::{AnimGraphLibrary, GraphEntry, GraphStatus};
use crate::{AnimNotify, Animator, AnimatorRuntime, OxideAnimationPlugin};
use bevy::animation::{AnimatedBy, AnimationClip, AnimationPlayer, AnimationTargetId};
use bevy::gltf::{Gltf, GltfNode};
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use oxide_protocol::animation::*;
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
        layers: vec![
            LayerDef {
                name: "Base".into(),
                default_state: "Move".into(),
                states: vec![StateDef {
                    name: "Move".into(),
                    motion: Motion::BlendSpace1D { param: "speed".into(), points: vec![(0.0, "idle".into()), (1.0, "walk".into())] },
                    ..Default::default()
                }],
                ..Default::default()
            },
            LayerDef {
                name: "Head".into(),
                weight_param: "wave".into(),
                fade: 0.0,
                mask: vec!["Head".into()],
                default_state: "Wave".into(),
                states: vec![StateDef { name: "Wave".into(), motion: Motion::Clip("wave".into()), ..Default::default() }],
                ..Default::default()
            },
        ],
    }
}

/// Una clip con: traslazione dell'osso radice da `root_from` a `root_to`,
/// rotazione della schiena e (facoltativa) della testa.
fn clip(fields: &TransformFields, root_to: Vec3, spine: Quat, head: Option<Quat>) -> AnimationClip {
    let mut clip = AnimationClip::default();
    clip.add_variable_curve_to_target(target(1), fields.translation_curve(vec![(0.0, Vec3::ZERO), (1.0, root_to)]).unwrap());
    clip.add_variable_curve_to_target(target(1), fields.rotation_curve(vec![(0.0, Quat::IDENTITY), (1.0, Quat::IDENTITY)]).unwrap());
    clip.add_variable_curve_to_target(target(2), fields.translation_curve(vec![(0.0, Vec3::Z), (1.0, Vec3::Z)]).unwrap());
    clip.add_variable_curve_to_target(target(3), fields.rotation_curve(vec![(0.0, spine), (1.0, spine)]).unwrap());
    let head = head.unwrap_or(Quat::IDENTITY);
    clip.add_variable_curve_to_target(target(4), fields.rotation_curve(vec![(0.0, head), (1.0, head)]).unwrap());
    // The legs too, as in real clips: the IK starts again from the pose of the clip every frame.
    for bone in 5..BONES.len() {
        clip.add_variable_curve_to_target(target(bone), fields.rotation_curve(vec![(0.0, Quat::IDENTITY), (1.0, Quat::IDENTITY)]).unwrap());
    }
    clip
}

fn app() -> (App, Entity, Vec<Entity>) {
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
        named_animations: [("Idle".into(), clips[0].clone()), ("Walk".into(), clips[1].clone()), ("Wave".into(), clips[2].clone())].into_iter().collect(),
        source: None,
    };
    let compiled = world.resource_scope(|world, mut clips: Mut<Assets<AnimationClip>>| {
        world.resource_scope(|world, mut graphs: Mut<Assets<bevy::animation::graph::AnimationGraph>>| {
            let nodes = world.resource::<Assets<GltfNode>>();
            let sources = Sources { gltfs: [("m.glb".to_owned(), &gltf)].into_iter().collect(), nodes };
            compile("test.oxanim", &def(), &sources, &mut clips, &mut graphs, 1).expect("compilation")
        })
    });
    world.resource_mut::<AnimGraphLibrary>().entries.insert(
        "test.oxanim".into(),
        GraphEntry { asset: None, gltfs: Vec::new(), status: GraphStatus::Ready, compiled: Some(Arc::new(compiled)), dirty: false, last_used: 0 },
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

fn rotation(app: &App, e: Entity) -> Quat {
    app.world().get::<Transform>(e).unwrap().rotation
}

#[test]
fn blend_space_root_motion_maschere_ed_eventi() {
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
    use crate::foot_ik::FootIk;
    use oxide_physics::{Collider, OxidePhysicsPlugin, RigidBody};
    let (mut app, character, bones) = app();
    app.add_plugins(OxidePhysicsPlugin);
    let world = app.world_mut();
    world.entity_mut(character).insert(FootIk { pelvis: "hips".into(), ..default() });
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
