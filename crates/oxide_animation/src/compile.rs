//! From the definition (`.oxanim`) and the glTFs it names to what the game needs:
//! the skeleton of the model, its clips (retargeted, compressed), the root motion
//! tracks and the [`Program`] that every character with this file runs.

use crate::clip::{ClipData, MorphLayout, RawClip, reaches};
use crate::curves::{RootTrack, TransformFields, strip_yaw};
use crate::graph::{MAX_FEET, Program};
use crate::matching::{NEVER, PoseSet, Recorded, Watched, global_of};
use crate::program;
use crate::retarget::{Humanoid, Retargeter, Role, Side, Turning};
use crate::skeleton::Skeleton;
use bevy::animation::AnimationClip;
use bevy::gltf::{Gltf, GltfNode};
use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, TaskPool};
use oxide_protocol::animation::{AnimGraphDef, ClipDef, NodeKind, TAG_NEVER};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct CompiledClip {
    pub name: String,
    pub source: String,
    pub duration: f32,
    pub root: Option<RootTrack>,
    pub retargeted: bool,
    /// How much larger the character is than the one the clip was made for.
    pub scale: f32,
    /// Memory of the clip, and of its samples before the compression.
    pub bytes: usize,
    pub raw_bytes: usize,
}

#[derive(Debug)]
pub struct CompiledGraph {
    /// Path of the `.oxanim` (or of the glTF for the preview of its clips).
    pub key: String,
    pub def: AnimGraphDef,
    pub program: Program,
    /// Aligned with the clips of the program.
    pub clips: Vec<CompiledClip>,
    pub skeleton: Arc<Skeleton>,
    pub root_bone: Option<usize>,
    /// The bones that some clip animates or some node corrects: the others keep the
    /// transform they have.
    pub animated: Vec<bool>,
    pub morphs: MorphLayout,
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
    use oxide_protocol::animation::{Motion, PoseGraph, PoseNode, StateDef, StateMachineDef};
    let mut names: Vec<String> = gltf.named_animations.keys().map(|k| k.to_string()).collect();
    names.sort();
    let clips: Vec<ClipDef> = names.iter().map(|n| ClipDef { name: n.clone(), source: format!("{path}#{n}"), ..Default::default() }).collect();
    let states = names.iter().map(|n| StateDef { name: n.clone(), motion: Motion::Clip(n.clone()), ..Default::default() }).collect();
    // A root bone with the usual name: clips with root motion stay
    // in the preview's frame.
    let root_bone = ["root", "Root", "ROOT"].into_iter().find(|n| gltf.named_nodes.contains_key(*n)).unwrap_or_default().to_owned();
    let machine = StateMachineDef { default_state: names.first().cloned().unwrap_or_default(), states, transitions: Vec::new() };
    AnimGraphDef {
        model: path.to_owned(),
        root_bone,
        parameters: Vec::new(),
        clips,
        motion_sets: Vec::new(),
        graph: PoseGraph { nodes: vec![PoseNode { name: "Clips".into(), at: None, node: NodeKind::StateMachine(machine) }], output: "Clips".into(), ..Default::default() },
    }
}

/// Runs `f` on every item, in parallel, and gives the results in order.
fn in_parallel<T: Sync, R: Send + 'static>(items: &[T], f: impl Fn(usize, &T) -> R + Sync) -> Vec<R> {
    let f = &f;
    ComputeTaskPool::get_or_init(TaskPool::default).scope(|scope| {
        for (i, item) in items.iter().enumerate() {
            scope.spawn(async move { f(i, item) });
        }
    })
}

/// The movement on the ground and the rotation around Z leave the pose: the root
/// motion gives them to the character. `space`: see [`RootTrack::build`].
fn strip_root(raw: &mut RawClip, bone: usize, rest: Transform, space: Transform) {
    let track = &mut raw.tracks[bone];
    let back = space.compute_affine().inverse();
    let home = space.transform_point(rest.translation);
    track.translation.iter_mut().for_each(|t| *t = back.transform_point3(home.with_z(space.transform_point(*t).z)));
    let turn = space.rotation;
    track.rotation.iter_mut().for_each(|r| *r = turn.inverse() * strip_yaw(turn * *r, turn * rest.rotation));
}

/// Builds everything. Errors are for the user (English, like the editor).
pub fn compile(key: &str, def: &AnimGraphDef, sources: &Sources, clips: &Assets<AnimationClip>, generation: u64) -> Result<CompiledGraph, Vec<String>> {
    let errors = def.validate();
    if !errors.is_empty() {
        return Err(errors);
    }
    let model = sources.gltf(&def.model).map_err(|e| vec![e])?;
    let skeleton = Arc::new(Skeleton::from_gltf(model, sources.nodes).ok_or_else(|| vec![format!("{}: nodes not loaded", def.model)])?);
    let root_bone = if def.root_bone.is_empty() {
        None
    } else {
        match skeleton.index(&def.root_bone) {
            Some(i) => Some(i),
            None => return Err(vec![format!("root_bone \"{}\" is not in {}", def.root_bone, def.model)]),
        }
    };

    // The skeletons of the clips to retarget, each one once.
    let mut retargeters: HashMap<&str, Result<(Skeleton, Retargeter), String>> = HashMap::new();
    for (file, _) in def.clips.iter().filter(|c| c.retarget).filter_map(ClipDef::source_parts) {
        retargeters.entry(file).or_insert_with(|| {
            let source = sources.gltf(file).ok().and_then(|g| Skeleton::from_gltf(g, sources.nodes)).ok_or_else(|| format!("cannot read the skeleton of {file}"))?;
            let retargeter = Retargeter::new(&source, &skeleton, root_bone)?;
            Ok((source, retargeter))
        });
    }

    let fields = TransformFields::default();
    let read = |clip: &ClipDef| -> Result<(RawClip, Option<RootTrack>, usize), String> {
        let handle = sources.clip_handle(clip)?;
        let asset = clips.get(&handle).ok_or_else(|| format!("clip \"{}\": animation not loaded", clip.name))?;
        let mut raw = match clip.source_parts().filter(|_| clip.retarget).and_then(|(file, _)| retargeters.get(file)) {
            Some(Ok((source, retargeter))) => {
                let searched = def.motion_sets.iter().flat_map(|set| &set.clips).any(|part| part.clip == clip.name);
                let turning = if clip.root_motion || searched { Turning::Root { looping: clip.looping } } else { Turning::Pelvis };
                retargeter.retarget(source, &skeleton, &RawClip::from_bevy(&fields, source, asset), turning)
            }
            Some(Err(e)) => return Err(format!("clip \"{}\": {e}", clip.name)),
            None => RawClip::from_bevy(&fields, &skeleton, asset),
        };
        let bytes = raw.bytes();
        let mut root = None;
        if let Some(r) = root_bone {
            let (rest, space) = (skeleton.bones[r].rest, skeleton.above_at_rest(r));
            root = RootTrack::build(&raw, r, rest, space);
            strip_root(&mut raw, r, rest, space);
        }
        Ok((raw, root, bytes))
    };
    let mut errors = Vec::new();
    let mut raws = Vec::with_capacity(def.clips.len());
    for result in in_parallel(&def.clips, |_, clip| read(clip)) {
        match result {
            Ok(raw) => raws.push(raw),
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    let morphs = MorphLayout::of(raws.iter().map(|(raw, _, _)| raw));
    let reaches = reaches(&skeleton);
    let data: Vec<ClipData> = in_parallel(&raws, |_, (raw, _, _)| ClipData::compress(raw, &skeleton, &reaches, &morphs));
    let (sets, watched) = motion_sets(def, &raws, &skeleton).map_err(|e| vec![e])?;
    let standing = held_feet(def, &skeleton);
    let moments = if standing.is_empty() { Vec::new() } else { in_parallel(&raws, |_, (raw, root, _)| standing.iter().map(|foot| stands_still(raw, root.as_ref(), &skeleton, *foot)).collect()) };
    let found = program::Found { sets, watched, standing, moments };
    let mut animated = vec![false; skeleton.bones.len()];
    // A clip can end at the rest pose without storing it: what it animated counts too.
    for (raw, _, _) in &raws {
        for (animated, track) in animated.iter_mut().zip(&raw.tracks) {
            *animated |= !track.translation.is_empty() || !track.rotation.is_empty() || !track.scale.is_empty();
        }
    }
    let compiled = def
        .clips
        .iter()
        .zip(raws)
        .zip(&data)
        .map(|((clip, (raw, root, raw_bytes)), data)| CompiledClip {
            name: clip.name.clone(),
            source: clip.source.clone(),
            duration: raw.duration,
            root,
            retargeted: clip.retarget,
            scale: match clip.source_parts().filter(|_| clip.retarget).and_then(|(file, _)| retargeters.get(file)) {
                Some(Ok((_, retargeter))) => retargeter.scale(),
                _ => 1.0,
            },
            bytes: data.bytes(),
            raw_bytes,
        })
        .collect();
    let program = program::build(def, data, found, &skeleton, root_bone, morphs.total)?;
    for bone in program.corrected() {
        animated[bone] = true;
    }
    Ok(CompiledGraph { key: key.to_owned(), def: def.clone(), program, clips: compiled, skeleton, root_bone, animated, morphs, generation })
}

/// The feet that some node of the graph holds where they stand.
fn held_feet(def: &AnimGraphDef, skeleton: &Skeleton) -> Vec<usize> {
    let mut out = Vec::new();
    def.for_each_graph(|_, graph| {
        for node in &graph.nodes {
            if let NodeKind::FootIk(feet) = &node.node
                && feet.hold > 0.0
            {
                out.extend(feet.legs.iter().filter_map(|leg| skeleton.index(&leg.foot)));
            }
        }
    });
    out.sort_unstable();
    out.dedup();
    out.truncate(MAX_FEET);
    out
}

/// A foot slower than this stands still, if it is as low as this over its lowest place:
/// metres per second, metres.
const STILL: (f32, f32) = (0.3, 0.07);

/// When a foot stands still in the world of the clip, 30 times a second.
fn stands_still(raw: &RawClip, root: Option<&RootTrack>, skeleton: &Skeleton, foot: usize) -> Box<[bool]> {
    let at = |frame: usize| {
        let place = global_of(skeleton, foot, &|bone| raw.local(bone, skeleton.bones[bone].rest, frame));
        let (moved, yaw) = root.map_or((Vec3::ZERO, 0.0), |root| root.at(raw.time_of(frame)));
        Quat::from_rotation_z(yaw) * place + moved.with_z(0.0)
    };
    let places: Vec<Vec3> = (0..raw.frames).map(at).collect();
    let lowest = places.iter().map(|p| p.z).fold(f32::MAX, f32::min);
    let step = raw.duration / (raw.frames - 1) as f32;
    let count = (raw.duration * 30.0).ceil() as usize + 1;
    (0..count)
        .map(|k| {
            let frame = (k as f32 / (count - 1) as f32 * (raw.frames - 1) as f32).round() as usize;
            let (a, b) = (frame.saturating_sub(2), (frame + 2).min(raw.frames - 1));
            let speed = places[a].distance(places[b]) / ((b - a).max(1) as f32 * step);
            speed < STILL.0 && places[frame].z < lowest + STILL.1
        })
        .collect()
}

/// Makes the rows of the motion sets that some node searches.
fn motion_sets(def: &AnimGraphDef, raws: &[(RawClip, Option<RootTrack>, usize)], skeleton: &Skeleton) -> Result<(Vec<Arc<PoseSet>>, Option<Watched>), String> {
    if def.motion_sets.is_empty() {
        return Ok((Vec::new(), None));
    }
    let humanoid = Humanoid::detect(skeleton);
    let still = RootTrack { fps: 1.0, translation: vec![Vec3::ZERO; 2], yaw: vec![0.0; 2] };
    let mut watched = None;
    let mut sets = Vec::with_capacity(def.motion_sets.len());
    for set in &def.motion_sets {
        let at = |e: String| format!("motion set \"{}\": {e}", set.name);
        let bone = |name: &str, role: Option<usize>, what: &str| match name {
            "" => role.ok_or_else(|| at(format!("{what} of the character is not known by its name: write it in `feet` and `hips`"))),
            name => skeleton.index(name).ok_or_else(|| at(format!("bone \"{name}\" is not in the model"))),
        };
        let foot = |k: usize, side| bone(set.feet.get(k).map_or("", String::as_str), humanoid.limb(Role::Foot(side)), "a foot");
        let own = Watched { feet: [foot(0, Side::Left)?, foot(1, Side::Right)?], hips: bone(&set.hips, humanoid.hips, "the hips")? };
        // The pose that a search starts from is looked at once for all the sets.
        if *watched.get_or_insert(own) != own {
            return Err(at("it looks at other bones than the other sets".into()));
        }
        let tags = set.tags();
        let recorded: Vec<Recorded> = set
            .clips
            .iter()
            .filter_map(|part| {
                let clip = def.clips.iter().position(|clip| clip.name == part.clip)?;
                let (raw, root, _) = &raws[clip];
                let bit = |name: &str| if name == TAG_NEVER { NEVER } else { tags.iter().position(|tag| *tag == name).map_or(0, |k| 1 << k) };
                let tags = part.tags.iter().map(|tag| (tag.from, if tag.to > 0.0 { tag.to } else { f32::MAX }, bit(&tag.name))).collect();
                Some(Recorded { clip, looping: def.clips[clip].looping, raw, root: root.as_ref().unwrap_or(&still), from: part.from, to: part.to, tags })
            })
            .collect();
        let set = PoseSet::build(&set.name, skeleton, own, &recorded, &set.ahead, set.weights.all());
        if set.rows() > 0 && !set.can_start() {
            return Err(at(format!("all of it is tagged \"{TAG_NEVER}\": there is no pose to start from")));
        }
        sets.push(Arc::new(set));
    }
    Ok((sets, watched))
}
