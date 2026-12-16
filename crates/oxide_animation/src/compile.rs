//! From the definition (`.oxanim`) to what the game needs: model skeleton,
//! resolved clips (retarget and additive versions included), root motion
//! tracks and Bevy's `AnimationGraph`.
//!
//! Shape of the graph:
//!
//! ```text
//! root (Add)
//! ├── pose (Blend)                 ← created first: Bevy adds the children in order
//! │   ├── clips of the Override layers  (layer mask)
//! │   └── one "preview" node per clip (no mask)
//! └── clips of the Additive layers      (additive version, layer mask)
//! ```
//!
//! The weight of each node is decided by the state machine at every update
//! (see `machine.rs`), per entity: the graph is shared.

use crate::curves::{RootTrack, TransformFields, sample_local, sample_times};
use crate::machine::MachineDef;
use crate::retarget::Retargeter;
use crate::skeleton::Skeleton;
use bevy::animation::graph::{AnimationGraph, AnimationNodeType};
use bevy::animation::AnimationClip;
use bevy::gltf::{Gltf, GltfNode};
use bevy::prelude::*;
use oxide_protocol::animation::{AnimGraphDef, ClipDef, LayerMode};
use std::collections::HashMap;

/// Samples per second of the clips built here (retarget, additive).
pub const RESAMPLE_FPS: f32 = 30.0;
/// Samples per second of the root motion tracks.
pub const ROOT_TRACK_FPS: f32 = 60.0;

#[derive(Clone, Debug)]
pub struct CompiledClip {
    pub name: String,
    pub source: String,
    pub handle: Handle<AnimationClip>,
    pub duration: f32,
    pub root: Option<RootTrack>,
    pub retargeted: bool,
}

#[derive(Debug)]
pub struct CompiledGraph {
    /// Path of the `.oxanim` (or of the glTF for the preview of its clips).
    pub key: String,
    pub def: AnimGraphDef,
    pub machine: MachineDef,
    pub graph: Handle<AnimationGraph>,
    pub clips: Vec<CompiledClip>,
    pub skeleton: Skeleton,
    pub root_bone: Option<usize>,
    pub generation: u64,
}

impl CompiledGraph {
    pub fn clip_index(&self, name: &str) -> Option<usize> {
        self.clips.iter().position(|c| c.name == name)
    }
}

/// The loaded glTFs, by Content path.
pub struct Sources<'a> {
    pub gltfs: HashMap<String, &'a Gltf>,
    pub nodes: &'a Assets<GltfNode>,
}

impl Sources<'_> {
    fn gltf(&self, path: &str) -> Result<&Gltf, String> {
        self.gltfs.get(path).copied().ok_or_else(|| format!("{path} is not loaded"))
    }

    fn clip_handle(&self, clip: &ClipDef) -> Result<Handle<AnimationClip>, String> {
        let (file, name) = clip.source_parts().ok_or_else(|| format!("clip \"{}\": bad source \"{}\"", clip.name, clip.source))?;
        let gltf = self.gltf(file)?;
        if let Some(handle) = gltf.named_animations.get(name) {
            return Ok(handle.clone());
        }
        if let Ok(index) = name.parse::<usize>()
            && let Some(handle) = gltf.animations.get(index)
        {
            return Ok(handle.clone());
        }
        let mut names: Vec<&str> = gltf.named_animations.keys().map(|k| &**k).collect();
        names.sort();
        Err(format!("clip \"{}\": {file} has no animation \"{name}\" (it has: {})", clip.name, names.join(", ")))
    }
}

/// A definition that plays the clips of a glTF as they are: for
/// previewing a model in the Asset Editor.
pub fn gltf_preview_def(path: &str, gltf: &Gltf) -> AnimGraphDef {
    use oxide_protocol::animation::{LayerDef, Motion, StateDef};
    let mut names: Vec<String> = gltf.named_animations.keys().map(|k| k.to_string()).collect();
    names.sort();
    let clips: Vec<ClipDef> = names.iter().map(|n| ClipDef { name: n.clone(), source: format!("{path}#{n}"), ..Default::default() }).collect();
    let states: Vec<StateDef> = names.iter().map(|n| StateDef { name: n.clone(), motion: Motion::Clip(n.clone()), ..Default::default() }).collect();
    // A root bone with the usual name: clips with root motion stay
    // in the preview's frame.
    let root_bone = ["root", "Root", "ROOT"].into_iter().find(|n| gltf.named_nodes.contains_key(*n)).unwrap_or_default().to_owned();
    AnimGraphDef {
        model: path.to_owned(),
        root_bone,
        parameters: Vec::new(),
        clips,
        layers: vec![LayerDef { name: "Base".into(), default_state: names.first().cloned().unwrap_or_default(), states, ..Default::default() }],
    }
}

/// Builds everything. Errors are for the user (English, like the editor).
pub fn compile(
    key: &str,
    def: &AnimGraphDef,
    sources: &Sources,
    clips: &mut Assets<AnimationClip>,
    graphs: &mut Assets<AnimationGraph>,
    generation: u64,
) -> Result<CompiledGraph, Vec<String>> {
    let mut errors = def.validate();
    if !errors.is_empty() {
        return Err(errors);
    }
    let model = sources.gltf(&def.model).map_err(|e| vec![e])?;
    let skeleton = Skeleton::from_gltf(model, sources.nodes).ok_or_else(|| vec![format!("{}: nodes not loaded", def.model)])?;
    let root_bone = if def.root_bone.is_empty() {
        None
    } else {
        match skeleton.index(&def.root_bone) {
            Some(i) => Some(i),
            None => return Err(vec![format!("root_bone \"{}\" is not in {}", def.root_bone, def.model)]),
        }
    };
    let fields = TransformFields::default();

    // Resolved clips (with retarget).
    let mut compiled: Vec<CompiledClip> = Vec::with_capacity(def.clips.len());
    let mut source_skeletons: HashMap<String, Skeleton> = HashMap::new();
    for clip in &def.clips {
        let handle = match sources.clip_handle(clip) {
            Ok(h) => h,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let Some(asset) = clips.get(&handle) else {
            errors.push(format!("clip \"{}\": animation not loaded", clip.name));
            continue;
        };
        let (handle, retargeted) = if clip.retarget {
            let (file, _) = clip.source_parts().unwrap_or_default();
            let source = match source_skeletons.get(file) {
                Some(s) => s.clone(),
                None => {
                    let Some(s) = sources.gltf(file).ok().and_then(|g| Skeleton::from_gltf(g, sources.nodes)) else {
                        errors.push(format!("clip \"{}\": cannot read the skeleton of {file}", clip.name));
                        continue;
                    };
                    source_skeletons.insert(file.to_owned(), s.clone());
                    s
                }
            };
            match Retargeter::new(&source, &skeleton, root_bone) {
                Ok(r) => {
                    let out = r.retarget(&fields, &source, &skeleton, asset, RESAMPLE_FPS);
                    (clips.add(out), true)
                }
                Err(e) => {
                    errors.push(format!("clip \"{}\": {e}", clip.name));
                    continue;
                }
            }
        } else {
            (handle, false)
        };
        let asset = clips.get(&handle).expect("clip just checked or added");
        let duration = asset.duration();
        if duration <= 0.0 {
            errors.push(format!("clip \"{}\" has no duration", clip.name));
        }
        let root = root_bone.and_then(|r| RootTrack::build(&fields, asset, skeleton.bones[r].target, skeleton.bones[r].rest, ROOT_TRACK_FPS));
        compiled.push(CompiledClip { name: clip.name.clone(), source: clip.source.clone(), handle, duration, root, retargeted });
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    // Additive versions, one per (clip, reference).
    let mut additive: HashMap<(usize, Option<(String, u32)>), Handle<AnimationClip>> = HashMap::new();
    for layer in def.layers.iter().filter(|l| l.mode == LayerMode::Additive) {
        let reference = layer.reference.as_ref().map(|(clip, t)| (clip.clone(), t.to_bits()));
        for state in &layer.states {
            for name in state.motion.clips() {
                let index = def.clips.iter().position(|c| c.name == name).unwrap_or(0);
                let key = (index, reference.clone());
                if additive.contains_key(&key) {
                    continue;
                }
                let (ref_clip, ref_time) = match &layer.reference {
                    Some((clip, t)) => (def.clips.iter().position(|c| &c.name == clip).unwrap_or(index), *t),
                    None => (index, 0.0),
                };
                let source = clips.get(&compiled[index].handle).cloned().unwrap_or_default();
                let reference_clip = clips.get(&compiled[ref_clip].handle).cloned().unwrap_or_default();
                let out = make_additive(&fields, &skeleton, &source, &reference_clip, ref_time);
                additive.insert(key, clips.add(out));
            }
        }
    }

    // The graph.
    let mut machine = MachineDef::from_def(def, &compiled.iter().map(|c| c.duration).collect::<Vec<_>>());
    let mut graph = AnimationGraph::new();
    let root = graph.root;
    graph.graph[root].node_type = AnimationNodeType::Add;
    let pose = graph.add_blend(1.0, root);
    for (li, layer) in def.layers.iter().enumerate() {
        let mask_bit: u64 = if layer.mask.is_empty() && layer.mask_exclude.is_empty() {
            0
        } else {
            match skeleton.mask(&layer.mask, &layer.mask_exclude) {
                Ok(inside) => {
                    for (bone, inside) in skeleton.bones.iter().zip(inside) {
                        if !inside {
                            graph.add_target_to_mask_group(bone.target, li as u32);
                        }
                    }
                    1 << li
                }
                Err(e) => return Err(vec![format!("layer \"{}\": {e}", layer.name)]),
            }
        };
        let reference = layer.reference.as_ref().map(|(clip, t)| (clip.clone(), t.to_bits()));
        for (si, state) in layer.states.iter().enumerate() {
            let mut nodes = Vec::new();
            for name in state.motion.clips() {
                let index = def.clips.iter().position(|c| c.name == name).unwrap_or(0);
                let node = match layer.mode {
                    LayerMode::Override => graph.add_clip_with_mask(compiled[index].handle.clone(), mask_bit, 1.0, pose),
                    LayerMode::Additive => {
                        let handle = additive[&(index, reference.clone())].clone();
                        graph.add_clip_with_mask(handle, mask_bit, 1.0, root)
                    }
                };
                nodes.push(node.index() as u32);
            }
            machine.layers[li].states[si].nodes = nodes;
        }
    }
    machine.preview_nodes = compiled.iter().map(|c| graph.add_clip(c.handle.clone(), 1.0, pose).index() as u32).collect();
    machine.node_count = graph.graph.node_count();
    let graph = graphs.add(graph);
    Ok(CompiledGraph { key: key.to_owned(), def: def.clone(), machine, graph, clips: compiled, skeleton, root_bone, generation })
}

/// The clip minus the reference pose: rotations `q · q_ref⁻¹`, translations
/// `p − p_ref`. Bevy adds it with `slerp(I, Δ, weight) · base`.
pub fn make_additive(fields: &TransformFields, skeleton: &Skeleton, clip: &AnimationClip, reference: &AnimationClip, ref_time: f32) -> AnimationClip {
    let times = sample_times(clip.duration(), RESAMPLE_FPS);
    let mut out = AnimationClip::default();
    for bone in &skeleton.bones {
        if clip.curves_for_target(bone.target).is_none() {
            continue;
        }
        let base = sample_local(fields, reference, bone.target, bone.rest, ref_time);
        let mut rot = Vec::with_capacity(times.len());
        let mut pos = Vec::with_capacity(times.len());
        for &t in &times {
            let local = sample_local(fields, clip, bone.target, bone.rest, t);
            rot.push((t, (local.rotation * base.rotation.inverse()).normalize()));
            pos.push((t, local.translation - base.translation));
        }
        if let Some(c) = fields.rotation_curve(rot) {
            out.add_variable_curve_to_target(bone.target, c);
        }
        if let Some(c) = fields.translation_curve(pos) {
            out.add_variable_curve_to_target(bone.target, c);
        }
    }
    out.set_duration(clip.duration());
    out
}
