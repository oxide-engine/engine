//! From the definition to the [`Program`] a character runs: names become indices,
//! and the nodes that give nothing to the output are left out.

use crate::blend::BlendSpace2D;
use crate::clip::{ClipData, CurveKeys};
use crate::correct::{FootIkRt, LookAtRt, TargetRt, TwoBoneIkRt};
use crate::graph::{ClipRt, EventRt, GraphRt, MachineRt, MaskRt, MatchRt, MotionRt, NodeRt, PlayerRt, Program, StateRt, TransitionRt, WeightBy, WeightRt};
use crate::matching::{PoseSet, Watched};
use crate::pose::Pose;
use crate::skeleton::Skeleton;
use bevy::math::{Vec2, Vec3};
use bevy::prelude::Transform;
use oxide_protocol::animation::{ANY_STATE, AnimGraphDef, GraphPath, IkTarget, Motion, NodeKind, PoseGraph, StateMachineDef, TagRule, path_text};
use std::collections::HashMap;
use std::sync::Arc;

/// The reference pose of a difference: the clip and its second (as bits), or the
/// first frame of each clip.
type Reference = Option<(usize, u32)>;

struct Builder<'a> {
    def: &'a AnimGraphDef,
    program: Program,
    root_bone: Option<usize>,
    references: HashMap<(usize, u32), Arc<[Transform]>>,
    /// Nodes of the main graph already built, for the saved poses.
    main: HashMap<String, usize>,
}

/// A graph while it is built.
#[derive(Default)]
struct Building {
    graph: GraphRt,
    /// A node under an additive one is another node: it gives a difference.
    done: HashMap<(String, Option<Reference>), usize>,
    /// How many take each node.
    takers: Vec<usize>,
}

/// What is found in the clips before they are compressed.
#[derive(Default)]
pub struct Found {
    /// The motion sets of the definition, in its order, and the bones they look at.
    pub sets: Vec<Arc<PoseSet>>,
    pub watched: Option<Watched>,
    /// See [`Program::standing`] and [`ClipRt::standing`].
    pub standing: Vec<usize>,
    pub moments: Vec<Vec<Box<[bool]>>>,
}

/// Builds the program. `data` are the clips of the definition, in its order;
/// the definition must be valid (`validate` empty).
pub fn build(def: &AnimGraphDef, data: Vec<ClipData>, found: Found, skeleton: &Arc<Skeleton>, root_bone: Option<usize>, morphs: usize) -> Result<Program, Vec<String>> {
    let curves = def.curve_names();
    let mut moments = found.moments.into_iter();
    let clips = def
        .clips
        .iter()
        .zip(data)
        .map(|(c, mut data)| {
            data.curves = c.curves.iter().filter_map(|k| Some(CurveKeys { at: curves.iter().position(|n| *n == k.name)?, keys: k.keys.clone() })).collect();
            ClipRt {
                name: c.name.clone(),
                duration: data.duration.max(1e-4),
                looping: c.looping,
                speed: c.speed,
                root_motion: c.root_motion,
                events: c.events.iter().map(|e| EventRt { time: e.time, name: e.name.clone(), sound: e.sound.clone() }).collect(),
                data,
                standing: moments.next().unwrap_or_default(),
            }
        })
        .collect();
    let program = Program {
        params: def.parameters.iter().map(|p| (p.name.clone(), p.default)).collect(),
        clips,
        rest: Pose { bones: skeleton.bones.iter().map(|b| b.rest).collect(), curves: vec![f32::NAN; curves.len()], morphs: vec![0.0; morphs] },
        zero: Pose::zero_difference(skeleton.bones.len(), curves.len(), morphs),
        curves,
        sets: found.sets,
        watched: found.watched,
        standing: found.standing,
        skeleton: skeleton.clone(),
        ..Program::default()
    };
    let mut builder = Builder { def, program, root_bone, references: HashMap::new(), main: HashMap::new() };
    let graph = builder.graph(&def.graph, &mut Vec::new(), None).map_err(|e| vec![e])?;
    builder.program.graph = graph;
    Ok(builder.program)
}

impl Builder<'_> {
    fn clip(&self, name: &str) -> usize {
        self.def.clips.iter().position(|c| c.name == name).unwrap_or(0)
    }

    fn param(&self, name: &str) -> Option<usize> {
        self.def.parameters.iter().position(|p| p.name == name)
    }

    fn weight(&self, value: f32, by: &str, fade: f32) -> WeightRt {
        let by = match (self.param(by), self.program.curve_index(by)) {
            (Some(p), _) => WeightBy::Param(p),
            (None, Some(c)) => WeightBy::Curve(c),
            (None, None) => WeightBy::Nothing,
        };
        WeightRt { value, by, fade: fade.max(0.0) }
    }

    fn group(&mut self, name: &str) -> Option<usize> {
        if name.is_empty() {
            return None;
        }
        let groups = &mut self.program.groups;
        Some(groups.iter().position(|g| g == name).unwrap_or_else(|| {
            groups.push(name.to_owned());
            groups.len() - 1
        }))
    }

    fn mask(&self, include: &[String], exclude: &[String], steps: u32) -> Result<Option<MaskRt>, String> {
        if include.is_empty() && exclude.is_empty() {
            return Ok(None);
        }
        let bones: Arc<[f32]> = self.program.skeleton.mask(include, exclude, steps)?.into();
        let root = self.root_bone.map_or(0.0, |r| bones[r]);
        let feet = std::array::from_fn(|k| self.program.standing.get(k).map_or(0.0, |foot| bones[*foot]));
        Ok(Some(MaskRt { bones, root, feet }))
    }

    fn bone(&self, name: &str) -> Result<usize, String> {
        self.program.skeleton.index(name).ok_or_else(|| format!("bone \"{name}\" is not in the model"))
    }

    /// The pose of a clip at a second, to take a difference from.
    fn reference_pose(&mut self, clip: usize, bits: u32) -> Arc<[Transform]> {
        let program = &self.program;
        self.references
            .entry((clip, bits))
            .or_insert_with(|| {
                let mut pose = Pose::default();
                program.clips[clip].data.sample(f32::from_bits(bits), &program.rest, &mut pose);
                pose.bones.into()
            })
            .clone()
    }

    fn player(&mut self, motion: &Motion, speed: f32, speed_param: &str, sync: &str, difference: Option<Reference>) -> PlayerRt {
        let motion = match motion {
            Motion::Clip(c) => MotionRt::Clip(self.clip(c)),
            Motion::BlendSpace1D { param, points } => MotionRt::Blend1D {
                param: self.param(param).unwrap_or(0),
                positions: points.iter().map(|(x, _)| *x).collect(),
                clips: points.iter().map(|(_, c)| self.clip(c)).collect(),
            },
            Motion::BlendSpace2D { x, y, points } => MotionRt::Blend2D {
                x: self.param(x).unwrap_or(0),
                y: self.param(y).unwrap_or(0),
                space: BlendSpace2D::new(points.iter().map(|((x, y), _)| Vec2::new(*x, *y)).collect()),
                clips: points.iter().map(|(_, c)| self.clip(c)).collect(),
            },
            Motion::Graph(_) => unreachable!("a graph is not played by a player"),
        };
        let difference = difference.map(|reference| {
            motion
                .clips()
                .iter()
                .map(|&clip| {
                    let (clip, bits) = reference.unwrap_or((clip, 0f32.to_bits()));
                    self.reference_pose(clip, bits)
                })
                .collect()
        });
        PlayerRt { motion, speed, speed_param: if speed_param.is_empty() { None } else { self.param(speed_param) }, group: self.group(sync), difference }
    }

    fn graph(&mut self, graph: &PoseGraph, path: &mut GraphPath, difference: Option<Reference>) -> Result<GraphRt, String> {
        let mut building = Building::default();
        let output = self.node(graph, &graph.output, path, difference, &mut building)?;
        building.graph.output = output;
        if path.is_empty() {
            self.program.saved.sort_unstable();
            for &saved in &self.program.saved {
                building.takers[saved] += 1;
            }
        }
        building.graph.shared = (0..building.takers.len()).filter(|&i| building.takers[i] > 1).collect();
        Ok(building.graph)
    }

    /// Builds a node after the ones it takes, and gives its index.
    fn node(&mut self, graph: &PoseGraph, name: &str, path: &mut GraphPath, difference: Option<Reference>, building: &mut Building) -> Result<usize, String> {
        let key = (name.to_owned(), difference);
        if let Some(&done) = building.done.get(&key) {
            building.takers[done] += 1;
            return Ok(done);
        }
        let node = graph.node(name).ok_or_else(|| format!("there is no node \"{name}\""))?;
        let at = |e: String| format!("\"{}\": {e}", path_text(path, name));
        let vector = |(x, y, z): (f32, f32, f32)| Vec3::new(x, y, z);
        let built = match &node.node {
            NodeKind::RestPose => NodeRt::Rest { difference: difference.is_some() },
            NodeKind::Play(play) => NodeRt::Player(self.player(&play.motion, play.speed, &play.speed_param, &play.sync, difference)),
            NodeKind::StateMachine(machine) => {
                for saved in node.node.saved_poses() {
                    let taken = self.node(graph, &saved, path, None, building)?;
                    // Counted once, however many states take it.
                    building.takers[taken] -= 1;
                    if !self.program.saved.contains(&taken) {
                        self.program.saved.push(taken);
                    }
                }
                NodeRt::Machine(self.machine(name, machine, path, difference)?)
            }
            NodeKind::Blend(blend) => NodeRt::Blend {
                mask: self.mask(&blend.mask, &blend.mask_exclude, blend.mask_steps).map_err(at)?,
                weight: self.weight(blend.weight, &blend.weight_by, blend.fade),
                base: self.node(graph, &blend.base, path, difference, building)?,
                pose: self.node(graph, &blend.pose, path, difference, building)?,
            },
            NodeKind::Additive(additive) => {
                let reference = additive.reference.as_ref().map(|(clip, t)| (self.clip(clip), t.to_bits()));
                NodeRt::Additive {
                    mask: self.mask(&additive.mask, &additive.mask_exclude, additive.mask_steps).map_err(at)?,
                    weight: self.weight(additive.weight, &additive.weight_by, additive.fade),
                    base: self.node(graph, &additive.base, path, difference, building)?,
                    pose: self.node(graph, &additive.pose, path, Some(reference), building)?,
                }
            }
            NodeKind::Inertialization(inertia) => {
                NodeRt::Inertia { pose: self.node(graph, &inertia.pose, path, difference, building)?, duration: inertia.duration.max(0.0) }
            }
            NodeKind::MotionMatching(matching) => {
                let set = self.def.motion_sets.iter().position(|set| set.name == matching.set).ok_or_else(|| at(format!("there is no motion set \"{}\"", matching.set)))?;
                let tags = self.def.motion_sets[set].tags();
                let rule = |rule: &TagRule| Some((1u32 << tags.iter().position(|tag| *tag == rule.tag)?, self.param(&rule.param)?));
                NodeRt::Match(MatchRt {
                    set,
                    every: matching.every,
                    blend: matching.blend,
                    keep: matching.keep,
                    stretch: matching.stretch,
                    rules: matching.rules.iter().filter_map(rule).collect(),
                })
            }
            NodeKind::SavedPose(saved) => NodeRt::Saved(*self.main.get(&saved.node).ok_or_else(|| at(format!("the main graph has no node \"{}\"", saved.node)))?),
            NodeKind::TwoBoneIk(ik) => {
                let bone = |name: &str| self.bone(name).map_err(at);
                let target = match &ik.target {
                    IkTarget::Param(param) => TargetRt::Param(self.param(param).unwrap_or(0)),
                    IkTarget::Bone { bone: name, offset } => TargetRt::Bone { bone: bone(name)?, offset: vector(*offset) },
                };
                let chain = [bone(&ik.root)?, bone(&ik.mid)?, bone(&ik.tip)?];
                NodeRt::TwoBoneIk {
                    weight: self.weight(ik.weight, &ik.weight_by, 0.0),
                    ik: TwoBoneIkRt { chain, target, pole: vector(ik.pole), tip_rotation: ik.tip_rotation, fade: ik.fade },
                    pose: self.node(graph, &ik.pose, path, difference, building)?,
                }
            }
            NodeKind::LookAt(look) => NodeRt::LookAt {
                weight: self.weight(look.weight, &look.weight_by, 0.0),
                look: LookAtRt {
                    target: self.param(&look.target).unwrap_or(0),
                    offset: vector(look.offset),
                    bones: look.bones.iter().map(|(name, share)| Ok((self.bone(name).map_err(at)?, *share))).collect::<Result<_, String>>()?,
                    max_angle: look.max_angle.to_radians(),
                    forward: vector(look.forward),
                    smoothing: look.smoothing,
                },
                pose: self.node(graph, &look.pose, path, difference, building)?,
            },
            NodeKind::FootIk(feet) => {
                let bone = |name: &str| self.bone(name).map_err(at);
                let legs: Vec<[usize; 3]> = feet.legs.iter().map(|leg| Ok([bone(&leg.thigh)?, bone(&leg.calf)?, bone(&leg.foot)?])).collect::<Result<_, String>>()?;
                NodeRt::FootIk {
                    weight: self.weight(feet.weight, &feet.weight_by, 0.0),
                    feet: FootIkRt {
                        pelvis: if feet.pelvis.is_empty() { None } else { Some(bone(&feet.pelvis)?) },
                        standing: legs.iter().map(|leg| self.program.standing.iter().position(|foot| *foot == leg[2])).collect(),
                        hold: feet.hold,
                        legs,
                        ray_above: feet.ray_above,
                        ray_below: feet.ray_below,
                        max_pelvis_drop: feet.max_pelvis_drop,
                        max_foot_raise: feet.max_foot_raise,
                        max_foot_angle: feet.max_foot_angle,
                        forward: vector(feet.forward),
                        smoothing: feet.smoothing,
                        ground_layers: feet.ground_layers,
                    },
                    pose: self.node(graph, &feet.pose, path, difference, building)?,
                }
            }
        };
        building.graph.nodes.push(built);
        building.graph.names.push(name.to_owned());
        building.takers.push(1);
        let index = building.graph.nodes.len() - 1;
        building.done.insert(key, index);
        if path.is_empty() && difference.is_none() {
            self.main.insert(name.to_owned(), index);
        }
        Ok(index)
    }

    fn machine(&mut self, name: &str, machine: &StateMachineDef, path: &mut GraphPath, difference: Option<Reference>) -> Result<MachineRt, String> {
        let index = |name: &str| machine.states.iter().position(|s| s.name == name);
        self.program.machines.push(path_text(path, name));
        let id = self.program.machines.len() - 1;
        let mut states = Vec::with_capacity(machine.states.len());
        for state in &machine.states {
            let (graph, speed, speed_param) = match &state.motion {
                Motion::Graph(graph) => {
                    path.push((name.to_owned(), state.name.clone()));
                    let built = self.graph(graph, path, difference)?;
                    path.pop();
                    (built, state.speed, self.param(&state.speed_param))
                }
                motion => {
                    let player = self.player(motion, state.speed, &state.speed_param, &state.sync, difference);
                    (GraphRt::single(NodeRt::Player(player), &state.name), 1.0, None)
                }
            };
            states.push(StateRt { name: state.name.clone(), graph, speed, speed_param });
        }
        let transitions = machine
            .transitions
            .iter()
            .filter_map(|t| {
                Some(TransitionRt {
                    from: if t.from == ANY_STATE { None } else { Some(index(&t.from)?) },
                    to: index(&t.to)?,
                    conditions: t.when.iter().filter_map(|c| Some((self.param(&c.param)?, c.test))).collect(),
                    exit_time: t.exit_time,
                    duration: t.duration.max(0.0),
                    blend: t.blend,
                })
            })
            .collect();
        Ok(MachineRt { id, default_state: index(&machine.default_state).unwrap_or(0), states, transitions })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::{MorphLayout, RawClip, reaches};
    use crate::graph::*;
    use crate::correct::Surroundings;
    use crate::pose::PosePool;
    use bevy::prelude::*;
    use oxide_protocol::animation::*;

    fn skeleton() -> Skeleton {
        let at = |z: f32| Transform::from_xyz(0.0, 0.0, z);
        Skeleton::from_bones(vec![("root".into(), None, at(0.0)), ("spine".into(), Some(0), at(1.0)), ("arm".into(), Some(1), at(0.4))])
    }

    /// A clip where every bone turns by `angle` and the root moves at `speed`.
    fn data(skeleton: &Skeleton, duration: f32, angle: f32, speed: f32) -> ClipData {
        let mut raw = RawClip::new(duration, skeleton.bones.len());
        let times: Vec<f32> = (0..raw.frames).map(|i| raw.time_of(i)).collect();
        raw.tracks[0].translation = times.iter().map(|t| Vec3::X * *t * speed).collect();
        for track in &mut raw.tracks[1..] {
            track.rotation = vec![Quat::from_rotation_z(angle); raw.frames];
        }
        ClipData::compress(&raw, skeleton, &reaches(skeleton), &MorphLayout::default())
    }

    fn clip(name: &str, looping: bool) -> ClipDef {
        ClipDef { name: name.into(), source: format!("m.glb#{name}"), looping, ..default() }
    }

    fn state(name: &str, motion: Motion) -> StateDef {
        StateDef { name: name.into(), motion, ..default() }
    }

    fn def() -> AnimGraphDef {
        let mut walk = clip("walk", true);
        walk.events = vec![EventDef { time: 0.1, name: "step".into(), sound: String::new() }];
        let param = |name: &str, default| ParamDef { name: name.into(), default };
        AnimGraphDef {
            model: "m.glb".into(),
            parameters: vec![param("speed", ParamValue::Float(0.0)), param("jump", ParamValue::Trigger), param("wave", ParamValue::Bool(false))],
            clips: vec![clip("idle", true), walk, clip("run", true), clip("jump", false), clip("wave", true)],
            graph: PoseGraph {
                nodes: vec![
                    node(
                        "Base",
                        NodeKind::StateMachine(StateMachineDef {
                            default_state: "Move".into(),
                            states: vec![
                                state("Move", Motion::BlendSpace1D { param: "speed".into(), points: vec![(0.0, "idle".into()), (1.0, "walk".into()), (4.0, "run".into())] }),
                                state("Jump", Motion::Clip("jump".into())),
                            ],
                            transitions: vec![
                                TransitionDef { from: "Move".into(), to: "Jump".into(), when: vec![Condition { param: "jump".into(), test: Test::Triggered }], ..default() },
                                TransitionDef { from: "Jump".into(), to: "Move".into(), exit_time: Some(0.9), ..default() },
                            ],
                        }),
                    ),
                    node("Wave", NodeKind::Play(PlayDef { motion: Motion::Clip("wave".into()), ..default() })),
                    node(
                        "Upper",
                        NodeKind::Blend(BlendDef { base: "Base".into(), pose: "Wave".into(), weight_by: "wave".into(), fade: 0.5, mask: vec!["spine".into()], ..default() }),
                    ),
                ],
                output: "Upper".into(),
                ..default()
            },
            ..default()
        }
    }

    fn node(name: &str, node: NodeKind) -> PoseNode {
        PoseNode { name: name.into(), at: None, node }
    }

    fn base(def: &mut AnimGraphDef) -> &mut StateMachineDef {
        def.graph.machine_mut("Base").unwrap()
    }

    fn upper(def: &mut AnimGraphDef) -> &mut BlendDef {
        match &mut def.graph.node_mut("Upper").unwrap().node {
            NodeKind::Blend(blend) => blend,
            _ => unreachable!(),
        }
    }

    fn set_node(def: &mut AnimGraphDef, name: &str, node: NodeKind) {
        def.graph.node_mut(name).unwrap().node = node;
    }

    const ANGLES: [f32; 5] = [0.0, 0.2, 0.6, 1.0, -1.0];

    struct Rig {
        program: Program,
        state: ProgramState,
        params: ParamValues,
        out: FrameOutput,
        pool: PosePool,
        pose: Pose,
    }

    impl Rig {
        fn new(def: &AnimGraphDef) -> Self {
            assert!(def.validate().is_empty(), "{:?}", def.validate());
            let skeleton = Arc::new(skeleton());
            // idle 2 s, walk 1 s, run 0.5 s, jump 1 s, wave 2 s.
            let clips = [2.0, 1.0, 0.5, 1.0, 2.0].iter().zip(ANGLES).map(|(d, a)| data(&skeleton, *d, a, 0.0)).collect();
            let found = Found { standing: vec![0], ..Default::default() };
            let program = build(def, clips, found, &skeleton, Some(0), 0).unwrap();
            let state = ProgramState::new(&program);
            Self { params: default_params(&program), state, program, out: default(), pool: default(), pose: default() }
        }

        fn set(&mut self, name: &str, value: ParamValue) {
            let index = self.program.param_index(name).unwrap();
            self.params[index] = value;
        }

        fn step(&mut self, dt: f32) {
            update(&self.program, &mut self.state, &mut self.params, dt, &mut self.out);
            evaluate(&self.program, &mut self.state, &Surroundings::NOTHING, dt, &mut self.pool, &mut self.pose);
        }

        fn clip(&self, name: &str) -> Option<Contribution> {
            self.out.contributions.iter().find(|c| self.program.clips[c.clip].name == name).copied()
        }

        fn machine(&self, id: usize) -> &crate::graph::MachineState {
            self.state.graph.machine(&self.program.graph, id).unwrap()
        }

        fn angle(&self, bone: usize) -> f32 {
            self.pose.bones[bone].rotation.to_scaled_axis().z
        }
    }

    #[test]
    fn a_blend_space_has_one_phase() {
        let mut rig = Rig::new(&def());
        rig.set("speed", ParamValue::Float(2.5)); // halfway between walk (1 s) and run (0.5 s)
        rig.step(0.25);
        let (walk, run) = (rig.clip("walk").unwrap(), rig.clip("run").unwrap());
        assert!((walk.weight - 0.5).abs() < 1e-4 && (run.weight - 0.5).abs() < 1e-4);
        // Mean speed of the cycle: 0.5/1 + 0.5/0.5 = 1.5 cycles/s → phase 0.375.
        assert!((walk.cursor.time - 0.375).abs() < 1e-4);
        assert!((run.cursor.time / 0.5 - 0.375).abs() < 1e-4, "same fraction of the cycle");
        assert!((rig.angle(1) - 0.4).abs() < 1e-3, "{}", rig.angle(1));
    }

    #[test]
    fn a_trigger_fires_a_transition_and_the_exit_time_ends_it() {
        let mut rig = Rig::new(&def());
        rig.set("jump", ParamValue::Bool(true));
        rig.step(0.1);
        assert_eq!(rig.out.transitions, vec![Fired { machine: 0, from: 0, to: 1 }]);
        assert_eq!(rig.params[1], ParamValue::Bool(false), "trigger consumed");
        let weights: Vec<f32> = rig.machine(0).stack.iter().map(|i| i.weight).collect();
        assert!((weights[0] - 0.5).abs() < 1e-4 && (weights[1] - 0.5).abs() < 1e-4, "halfway through the fade: {weights:?}");
        assert!((rig.angle(1) - 0.5).abs() < 1e-3);
        rig.step(0.1);
        assert_eq!(rig.machine(0).stack.len(), 1, "fade finished");
        for _ in 0..6 {
            rig.step(0.1);
        }
        // Transitions are checked at the start of the update: not at 0.8, yes after the step past 90%.
        rig.step(0.2);
        assert!(rig.out.transitions.is_empty());
        rig.step(0.01);
        assert_eq!(rig.out.transitions, vec![Fired { machine: 0, from: 1, to: 0 }]);
    }

    #[test]
    fn an_unused_trigger_turns_off() {
        let mut rig = Rig::new(&def());
        let Rig { program, state, params, .. } = &mut rig;
        state.graph.for_each_machine(&program.graph, &mut |machine, state| {
            if machine.id == 0 {
                state.force(program, machine, 1, params, 0.0);
            }
        });
        rig.set("jump", ParamValue::Bool(true));
        rig.step(0.01);
        assert_eq!(rig.params[1], ParamValue::Bool(false));
        assert!(rig.out.transitions.is_empty());
        assert_eq!(rig.machine(0).stack[0].state, 1);
    }

    #[test]
    fn a_layer_takes_only_the_bones_of_its_mask() {
        let mut rig = Rig::new(&def());
        rig.set("wave", ParamValue::Bool(true));
        rig.step(0.25);
        // Halfway through the 0.5 s fade.
        assert!((rig.clip("wave").unwrap().weight - 0.5).abs() < 1e-4);
        assert!((rig.angle(1) + 0.5).abs() < 1e-3, "{}", rig.angle(1));
        rig.step(1.0);
        assert!((rig.angle(2) + 1.0).abs() < 1e-3);
        assert!(rig.clip("idle").unwrap().weight > 0.99, "the bones outside the mask still play it");
        assert_eq!((rig.clip("idle").unwrap().feet[0], rig.clip("wave").unwrap().feet[0]), (1.0, 0.0), "the arm says nothing of the feet");
    }

    #[test]
    fn an_interrupted_fade_starts_from_the_pose_on_screen() {
        let mut def = def();
        base(&mut def).transitions[1] = TransitionDef { from: "Jump".into(), to: "Move".into(), when: vec![Condition { param: "wave".into(), test: Test::IsTrue }], ..default() };
        let mut rig = Rig::new(&def);
        rig.set("jump", ParamValue::Bool(true));
        rig.step(0.1);
        let before = rig.angle(1);
        rig.set("wave", ParamValue::Bool(true));
        rig.step(0.0);
        // The upper layer fades in with time: with no time passed the pose is the same.
        assert_eq!(rig.machine(0).stack.len(), 3);
        assert!((rig.angle(1) - before).abs() < 1e-3, "{} after {before}", rig.angle(1));
    }

    #[test]
    fn a_group_shares_the_phase_between_layers() {
        let mut def = def();
        base(&mut def).states[0].sync = "steps".into();
        set_node(&mut def, "Wave", NodeKind::Play(PlayDef { motion: Motion::Clip("run".into()), sync: "steps".into(), ..default() }));
        let mut rig = Rig::new(&def);
        rig.set("speed", ParamValue::Float(1.0));
        for _ in 0..7 {
            rig.step(0.1);
        }
        // The hidden layer does not count: the walk goes at its speed.
        assert!((rig.clip("walk").unwrap().cursor.time - 0.7).abs() < 1e-3);
        rig.set("wave", ParamValue::Bool(true));
        let mut steps = 0;
        for _ in 0..10 {
            rig.step(0.1);
            let (walk, run) = (rig.clip("walk").unwrap(), rig.clip("run").unwrap());
            assert!((walk.cursor.time - run.cursor.time / 0.5).abs() < 1e-3, "in step: {} {}", walk.cursor.time, run.cursor.time);
            assert!(walk.cursor.wraps == 1 || walk.cursor.prev < walk.cursor.time);
            steps += crossed_events(&rig.program.clips[1], &walk.cursor).count();
        }
        // The run is twice as fast: together they go at a speed in between.
        assert!((1..=2).contains(&steps), "{steps}");
    }

    #[test]
    fn a_state_enters_where_its_group_is() {
        let mut def = def();
        for state in &mut base(&mut def).states {
            state.sync = "steps".into();
        }
        def.clips[3].looping = true;
        let mut rig = Rig::new(&def);
        rig.set("speed", ParamValue::Float(1.0));
        rig.step(0.6);
        rig.set("jump", ParamValue::Bool(true));
        rig.step(0.05);
        assert!((rig.clip("jump").unwrap().cursor.time - 0.65).abs() < 1e-3, "{:?}", rig.clip("jump"));
        assert!((rig.clip("jump").unwrap().cursor.prev - 0.6).abs() < 1e-3);
    }

    #[test]
    fn an_inertial_transition_moves_on_without_the_old_state() {
        let mut def = def();
        base(&mut def).transitions[0].blend = TransitionBlend::Inertial;
        base(&mut def).transitions[0].duration = 0.3;
        let mut rig = Rig::new(&def);
        for _ in 0..5 {
            rig.step(1.0 / 60.0);
        }
        rig.set("jump", ParamValue::Bool(true));
        let mut last = rig.angle(1);
        for i in 0..30 {
            rig.step(1.0 / 60.0);
            assert_eq!(rig.machine(0).stack.len(), 1, "only the new state plays");
            assert!(rig.angle(1) >= last - 1e-4 && rig.angle(1) - last < 0.12, "step {i}: {last} → {}", rig.angle(1));
            last = rig.angle(1);
        }
        assert!((last - 1.0).abs() < 1e-3, "arrived: {last}");
    }

    #[test]
    fn curves_blend_and_weigh_a_layer() {
        let mut def = def();
        let curve = |value: f32| vec![CurveDef { name: "arms".into(), keys: vec![(0.0, value)] }];
        def.clips[1].curves = curve(0.4);
        def.clips[2].curves = curve(1.0);
        *upper(&mut def) = BlendDef { weight_by: "arms".into(), fade: 0.0, ..upper(&mut def).clone() };
        let mut rig = Rig::new(&def);
        rig.step(0.01);
        assert!(rig.state.curves[0].is_nan(), "idle has no such curve");
        rig.set("speed", ParamValue::Float(2.5));
        rig.step(0.01);
        assert!((rig.state.curves[0] - 0.7).abs() < 1e-4);
        rig.step(0.01);
        assert!((rig.clip("wave").unwrap().weight - 0.7).abs() < 1e-4, "the layer follows the curve of the frame before");
    }

    #[test]
    fn an_additive_layer_adds_the_difference() {
        let mut def = def();
        let additive = AdditiveDef { base: "Base".into(), pose: "Wave".into(), mask: vec!["arm".into()], reference: Some(("idle".into(), 0.0)), ..default() };
        set_node(&mut def, "Upper", NodeKind::Additive(additive));
        let mut rig = Rig::new(&def);
        rig.set("speed", ParamValue::Float(1.0));
        rig.step(0.1);
        assert!((rig.angle(1) - 0.2).abs() < 1e-3, "outside the mask");
        assert!((rig.angle(2) + 0.8).abs() < 1e-3, "walk 0.2 + (wave −1 − idle 0): {}", rig.angle(2));
        assert!(rig.pose.bones[2].scale.distance(Vec3::ONE) < 1e-5);
        assert_eq!((rig.clip("walk").unwrap().feet[0], rig.clip("wave").unwrap().feet[0]), (1.0, 0.0));
    }

    #[test]
    fn events_are_crossed_with_the_loop() {
        let rig = Rig::new(&def());
        let walk = &rig.program.clips[1];
        let mut cursor = ClipCursor { time: 0.9, ..default() };
        advance_cursor(&mut cursor, walk, 0.25); // 0.9 → 0.15 through 0
        assert_eq!(cursor.wraps, 1);
        assert_eq!(crossed_events(walk, &cursor).count(), 1);
        advance_cursor(&mut cursor, walk, 0.25); // 0.15 → 0.4
        assert_eq!(crossed_events(walk, &cursor).count(), 0);
    }

    #[test]
    fn a_preview_plays_one_clip() {
        let mut rig = Rig::new(&def());
        rig.state.preview = Some((3, ClipCursor::default()));
        rig.step(2.0);
        assert_eq!(rig.out.contributions.len(), 1);
        assert_eq!(rig.out.contributions[0].cursor.time, 1.0, "a clip without loop stops at the end");
        assert!((rig.angle(1) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn a_state_that_restarts_reaches_an_exit_at_the_end_of_the_cycle() {
        let mut def = def();
        def.clips[3].looping = true;
        base(&mut def).transitions[1].exit_time = Some(1.0);
        let mut rig = Rig::new(&def);
        rig.set("jump", ParamValue::Bool(true));
        let mut back = 0;
        for i in 0..20 {
            rig.step(0.1);
            if rig.out.transitions.iter().any(|t| t.to == 0) {
                back = i;
                break;
            }
        }
        assert!((9..=11).contains(&back), "after the cycle of 1 s: {back}");
    }

    #[test]
    fn a_state_holds_a_graph_with_a_machine_and_a_saved_pose() {
        let mut def = def();
        let inner = PoseGraph {
            nodes: vec![
                node("Legs", NodeKind::SavedPose(SavedPoseDef { node: "Wave".into() })),
                node(
                    "Arms",
                    NodeKind::StateMachine(StateMachineDef { default_state: "Hold".into(), states: vec![state("Hold", Motion::Clip("run".into()))], transitions: vec![] }),
                ),
                node("Both", NodeKind::Blend(BlendDef { base: "Legs".into(), pose: "Arms".into(), mask: vec!["arm".into()], ..default() })),
            ],
            output: "Both".into(),
            ..default()
        };
        base(&mut def).states[1].motion = Motion::Graph(inner);
        def.graph.output = "Base".into();
        let mut rig = Rig::new(&def);
        assert_eq!(rig.program.machines, ["Base", "Base/Jump/Arms"]);
        assert_eq!(rig.program.graph.nodes.len(), 2, "the layer gives nothing to the output: it is left out");
        rig.step(0.1);
        assert!(rig.clip("wave").is_none(), "nobody takes the saved pose yet");
        rig.set("jump", ParamValue::Bool(true));
        for _ in 0..5 {
            rig.step(0.1);
        }
        assert!((rig.angle(1) + 1.0).abs() < 1e-3, "the saved pose: {}", rig.angle(1));
        assert!((rig.angle(2) - 0.6).abs() < 1e-3, "the machine inside: {}", rig.angle(2));
        assert_eq!(rig.clip("run").unwrap().machine, Some(1));
        assert!((rig.clip("wave").unwrap().weight - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_pose_taken_twice_is_made_once() {
        let mut def = def();
        // The same walk under a layer and, as a difference, on top of it.
        let shake = AdditiveDef { base: "Upper".into(), pose: "Wave".into(), reference: Some(("idle".into(), 0.0)), ..default() };
        def.graph.nodes.push(node("Shake", NodeKind::Additive(shake)));
        def.graph.nodes.push(node("Again", NodeKind::Blend(BlendDef { base: "Shake".into(), pose: "Upper".into(), weight: 0.5, ..default() })));
        def.graph.output = "Again".into();
        let mut rig = Rig::new(&def);
        // Base, Wave, Upper, Wave as a difference, Shake, Again.
        assert_eq!(rig.program.graph.nodes.len(), 6);
        assert_eq!(rig.program.graph.shared.len(), 1);
        rig.step(0.1);
        assert!((rig.angle(1) + 0.5).abs() < 1e-3, "halfway between 0 and −1: {}", rig.angle(1));
    }

    #[test]
    fn inertialization_absorbs_a_switch() {
        let mut def = def();
        *upper(&mut def) = BlendDef { fade: 0.0, mask: vec![], ..upper(&mut def).clone() };
        def.graph.nodes.push(node("Smooth", NodeKind::Inertialization(InertializationDef { pose: "Upper".into(), duration: 0.3 })));
        def.graph.output = "Smooth".into();
        let mut rig = Rig::new(&def);
        for _ in 0..5 {
            rig.step(1.0 / 60.0);
        }
        rig.set("wave", ParamValue::Bool(true));
        let mut last = rig.angle(1);
        for i in 0..30 {
            rig.step(1.0 / 60.0);
            assert!(rig.angle(1) <= last + 1e-4 && last - rig.angle(1) < 0.12, "step {i}: {last} → {}", rig.angle(1));
            last = rig.angle(1);
        }
        assert!((last + 1.0).abs() < 1e-3, "arrived: {last}");
        assert!(rig.clip("idle").is_none(), "only the new pose is sampled");
    }

    #[test]
    fn corrections_go_in_the_order_of_the_graph() {
        let mut def = def();
        def.parameters.push(ParamDef { name: "hand".into(), default: ParamValue::Target });
        let ik = TwoBoneIkDef { pose: "Base".into(), root: "root".into(), mid: "spine".into(), tip: "arm".into(), target: IkTarget::Param("hand".into()), fade: 0.0, ..default() };
        def.graph.nodes.push(node("Reach", NodeKind::TwoBoneIk(ik)));
        // The wave comes after the IK: it covers it on the arm.
        *upper(&mut def) = BlendDef { base: "Reach".into(), mask: vec!["arm".into()], fade: 0.0, ..upper(&mut def).clone() };
        let mut rig = Rig::new(&def);
        assert!(rig.program.needs_surroundings());
        let goal = Transform::from_xyz(0.7, 0.0, 0.7);
        let mut reach = |wave: bool| {
            rig.set("wave", ParamValue::Bool(wave));
            let targets = [None, None, None, Some(goal)];
            update(&rig.program, &mut rig.state, &mut rig.params, 0.1, &mut rig.out);
            evaluate(&rig.program, &mut rig.state, &Surroundings { targets: &targets, ..Surroundings::NOTHING }, 0.1, &mut rig.pool, &mut rig.pose);
            let b = &rig.pose.bones;
            (b[0].mul_transform(b[1]).mul_transform(b[2]).translation, rig.angle(2))
        };
        let (hand, _) = reach(false);
        assert!(hand.distance(goal.translation) < 1e-3, "{hand}");
        let (hand, angle) = reach(true);
        assert!(hand.distance(goal.translation) < 1e-3 && (angle + 1.0).abs() < 1e-3, "{hand} {angle}");
    }

    #[test]
    fn a_bone_that_is_not_there_is_told() {
        let mut def = def();
        def.graph.nodes.push(node("Feet", NodeKind::FootIk(FootIkDef { pose: "Upper".into(), ..default() })));
        def.graph.output = "Feet".into();
        let skeleton = Arc::new(skeleton());
        let clips = [2.0, 1.0, 0.5, 1.0, 2.0].iter().zip(ANGLES).map(|(d, a)| data(&skeleton, *d, a, 0.0)).collect();
        let errors = build(&def, clips, Default::default(), &skeleton, Some(0), 0).unwrap_err();
        assert!(errors[0].contains("\"Feet\"") && errors[0].contains("thigh_l"), "{errors:?}");
    }
}
