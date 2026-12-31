//! From the definition to the [`Program`] a character runs: names become
//! indices, layers become nodes.

use crate::blend::BlendSpace2D;
use crate::graph::{ClipRt, EventRt, GraphRt, MachineRt, MaskRt, MotionRt, NodeRt, PlayerRt, Program, StateRt, TransitionRt, WeightBy, WeightRt};
use crate::pose::Pose;
use crate::skeleton::Skeleton;
use crate::clip::{ClipData, CurveKeys};
use bevy::math::Vec2;
use bevy::prelude::Transform;
use oxide_protocol::animation::{ANY_STATE, AnimGraphDef, LayerDef, LayerMode, Motion, StateDef};
use std::collections::HashMap;
use std::sync::Arc;

/// The reference pose of a difference: the clip and its second (as bits), or the
/// first frame of each clip.
type Reference = Option<(usize, u32)>;

struct Builder<'a> {
    def: &'a AnimGraphDef,
    program: Program,
    root_bone: Option<usize>,
    skeleton: &'a Skeleton,
    references: HashMap<(usize, u32), Arc<[Transform]>>,
}

/// Builds the program. `data` are the clips of the definition, in its order;
/// the definition must be valid (`validate` empty).
pub fn build(def: &AnimGraphDef, data: Vec<ClipData>, skeleton: &Skeleton, root_bone: Option<usize>, morphs: usize) -> Result<Program, Vec<String>> {
    let curves = def.curve_names();
    let bones = skeleton.bones.len();
    let clips = def
        .clips
        .iter()
        .zip(data)
        .map(|(c, mut data)| {
            data.curves = c.curves.iter().filter_map(|k| Some(CurveKeys { at: curves.iter().position(|n| *n == k.name)?, keys: k.keys.clone() })).collect();
            (c, data)
        })
        .map(|(c, data)| ClipRt {
            name: c.name.clone(),
            duration: data.duration.max(1e-4),
            looping: c.looping,
            speed: c.speed,
            root_motion: c.root_motion,
            events: c.events.iter().map(|e| EventRt { time: e.time, name: e.name.clone(), sound: e.sound.clone() }).collect(),
            data,
        })
        .collect();
    let program = Program {
        params: def.parameters.iter().map(|p| (p.name.clone(), p.default)).collect(),
        groups: Vec::new(),
        clips,
        machines: Vec::new(),
        graph: GraphRt::default(),
        rest: Pose { bones: skeleton.bones.iter().map(|b| b.rest).collect(), curves: vec![f32::NAN; curves.len()], morphs: vec![0.0; morphs] },
        zero: Pose::zero_difference(bones, curves.len(), morphs),
        curves,
    };
    let mut builder = Builder { def, program, root_bone, skeleton, references: HashMap::new() };
    let graph = builder.layers()?;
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

    fn mask(&self, include: &[String], exclude: &[String]) -> Result<Option<MaskRt>, String> {
        if include.is_empty() && exclude.is_empty() {
            return Ok(None);
        }
        let bones: Arc<[f32]> = self.skeleton.mask(include, exclude)?.into_iter().map(|inside| f32::from(u8::from(inside))).collect();
        let root = self.root_bone.map_or(0.0, |r| bones[r]);
        Ok(Some(MaskRt { bones, root }))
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

    fn player(&mut self, state: &StateDef, difference: Option<Reference>) -> PlayerRt {
        let motion = match &state.motion {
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
        PlayerRt {
            motion,
            speed: state.speed,
            speed_param: if state.speed_param.is_empty() { None } else { self.param(&state.speed_param) },
            group: self.group(&state.sync),
            difference,
        }
    }

    fn machine(&mut self, layer: &LayerDef, difference: Option<Reference>) -> MachineRt {
        let index = |name: &str| layer.states.iter().position(|s| s.name == name);
        self.program.machines.push(layer.name.clone());
        let id = self.program.machines.len() - 1;
        let states = layer
            .states
            .iter()
            .map(|s| StateRt { name: s.name.clone(), graph: GraphRt::single(NodeRt::Player(self.player(s, difference))) })
            .collect();
        let transitions = layer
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
        MachineRt { id, default_state: index(&layer.default_state).unwrap_or(0), states, transitions }
    }

    /// Each layer over the ones before it.
    fn layers(&mut self) -> Result<GraphRt, Vec<String>> {
        let mut nodes = vec![NodeRt::Rest { difference: false }];
        let mut below = 0;
        let def = self.def;
        for (i, layer) in def.layers.iter().enumerate() {
            let mask = self.mask(&layer.mask, &layer.mask_exclude).map_err(|e| vec![format!("layer \"{}\": {e}", layer.name)])?;
            let difference = (layer.mode == LayerMode::Additive).then(|| layer.reference.as_ref().map(|(clip, t)| (self.clip(clip), t.to_bits())));
            nodes.push(NodeRt::Machine(self.machine(layer, difference)));
            let pose = nodes.len() - 1;
            if i == 0 && layer.mode == LayerMode::Override && mask.is_none() {
                below = pose;
                continue;
            }
            let weight = self.weight(layer.weight, &layer.weight_param, layer.fade);
            nodes.push(match layer.mode {
                LayerMode::Override => NodeRt::Blend { base: below, pose, weight, mask },
                LayerMode::Additive => NodeRt::Additive { base: below, pose, weight, mask },
            });
            below = nodes.len() - 1;
        }
        Ok(GraphRt { nodes, output: below, shared: Vec::new() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::{MorphLayout, RawClip, reaches};
    use crate::graph::*;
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
            layers: vec![
                LayerDef {
                    name: "Base".into(),
                    default_state: "Move".into(),
                    states: vec![
                        state("Move", Motion::BlendSpace1D { param: "speed".into(), points: vec![(0.0, "idle".into()), (1.0, "walk".into()), (4.0, "run".into())] }),
                        state("Jump", Motion::Clip("jump".into())),
                    ],
                    transitions: vec![
                        TransitionDef { from: "Move".into(), to: "Jump".into(), when: vec![Condition { param: "jump".into(), test: Test::Triggered }], ..default() },
                        TransitionDef { from: "Jump".into(), to: "Move".into(), exit_time: Some(0.9), ..default() },
                    ],
                    ..default()
                },
                LayerDef {
                    name: "Upper".into(),
                    weight_param: "wave".into(),
                    fade: 0.5,
                    mask: vec!["spine".into()],
                    default_state: "Wave".into(),
                    states: vec![state("Wave", Motion::Clip("wave".into()))],
                    ..default()
                },
            ],
            ..default()
        }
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
            let skeleton = skeleton();
            // idle 2 s, walk 1 s, run 0.5 s, jump 1 s, wave 2 s.
            let clips = [2.0, 1.0, 0.5, 1.0, 2.0].iter().zip(ANGLES).map(|(d, a)| data(&skeleton, *d, a, 0.0)).collect();
            let program = build(def, clips, &skeleton, Some(0), 0).unwrap();
            let state = ProgramState::new(&program);
            Self { params: default_params(&program), state, program, out: default(), pool: default(), pose: default() }
        }

        fn set(&mut self, name: &str, value: ParamValue) {
            let index = self.program.param_index(name).unwrap();
            self.params[index] = value;
        }

        fn step(&mut self, dt: f32) {
            update(&self.program, &mut self.state, &mut self.params, dt, &mut self.out);
            evaluate(&self.program, &mut self.state, dt, &mut self.pool, &mut self.pose);
        }

        fn clip(&self, name: &str) -> Option<Contribution> {
            self.out.contributions.iter().find(|c| self.program.clips[c.clip].name == name).copied()
        }

        fn machine(&self, id: usize) -> &MachineState {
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
    }

    #[test]
    fn an_interrupted_fade_starts_from_the_pose_on_screen() {
        let mut def = def();
        def.layers[0].transitions[1] = TransitionDef { from: "Jump".into(), to: "Move".into(), when: vec![Condition { param: "wave".into(), test: Test::IsTrue }], ..default() };
        let mut rig = Rig::new(&def);
        rig.set("jump", ParamValue::Bool(true));
        rig.step(0.1);
        let before = rig.angle(1);
        rig.set("wave", ParamValue::Bool(true));
        def.layers.truncate(1);
        rig.step(0.0);
        // The upper layer fades in with time: with no time passed the pose is the same.
        assert_eq!(rig.machine(0).stack.len(), 3);
        assert!((rig.angle(1) - before).abs() < 1e-3, "{} after {before}", rig.angle(1));
    }

    #[test]
    fn a_group_shares_the_phase_between_layers() {
        let mut def = def();
        def.layers[0].states[0].sync = "steps".into();
        def.layers[1].states[0] = StateDef { sync: "steps".into(), ..state("Wave", Motion::Clip("run".into())) };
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
        for state in &mut def.layers[0].states {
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
        def.layers[0].transitions[0].blend = TransitionBlend::Inertial;
        def.layers[0].transitions[0].duration = 0.3;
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
        def.layers[1] = LayerDef { weight_param: "arms".into(), fade: 0.0, ..def.layers[1].clone() };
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
        def.layers[1] = LayerDef { mode: LayerMode::Additive, weight_param: String::new(), mask: vec!["arm".into()], reference: Some(("idle".into(), 0.0)), ..def.layers[1].clone() };
        let mut rig = Rig::new(&def);
        rig.set("speed", ParamValue::Float(1.0));
        rig.step(0.1);
        assert!((rig.angle(1) - 0.2).abs() < 1e-3, "outside the mask");
        assert!((rig.angle(2) + 0.8).abs() < 1e-3, "walk 0.2 + (wave −1 − idle 0): {}", rig.angle(2));
        assert!(rig.pose.bones[2].scale.distance(Vec3::ONE) < 1e-5);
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
        def.layers[0].transitions[1].exit_time = Some(1.0);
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
}
