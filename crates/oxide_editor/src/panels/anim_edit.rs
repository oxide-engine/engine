//! The edits to an animation graph (`.oxanim`) made from the interface: nodes,
//! states, transitions and parameters, with the references kept consistent. Data
//! only, no interface.

use crate::i18n::trf;
use oxide_protocol::animation::{
    ANY_STATE, AdditiveDef, AnimGraphDef, BlendDef, ClipDef, Condition, FootIkDef, GraphPath, InertializationDef, LookAtDef, Motion, MotionMatchingDef, MotionSetDef, NodeKind, ParamDef, ParamValue,
    PlayDef, PoseGraph, PoseNode, SavedPoseDef, SetClipDef, StateDef, StateMachineDef, Test, TransitionDef, TwoBoneIkDef,
};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::Path;

/// `base`, or `base 2`, `base 3`… if the name is already taken.
fn unique<'a>(base: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    if !taken.clone().any(|name| name == base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base} {n}")).find(|name| !taken.clone().any(|t| t == name)).expect("the series is infinite")
}

/// A new graph for a character: all its animations, and a state machine with a
/// state that shows the first one.
pub fn new_graph(character: &str, animations: &[String]) -> anyhow::Result<String> {
    let mut def = AnimGraphDef {
        model: character.to_owned(),
        clips: animations.iter().map(|name| ClipDef { name: name.clone(), source: format!("{character}#{name}"), ..Default::default() }).collect(),
        graph: PoseGraph {
            nodes: vec![PoseNode { name: "Body".into(), at: None, node: NodeKind::StateMachine(StateMachineDef::default()) }],
            output: "Body".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let motion = Motion::Clip(animations.first().cloned().unwrap_or_default());
    let machine = def.graph.machine_mut("Body").expect("just made");
    add_state(machine, animations.first().map_or("New State", String::as_str), motion, None);
    def.to_ron().map_err(anyhow::Error::msg)
}

// ---- Clips of the files of the Content ---------------------------------------

/// What a model says of its animations and of its bones, read from its JSON alone.
#[derive(Clone, Debug, Default)]
pub struct ClipFile {
    /// In the Content.
    path: String,
    /// The names of the animations, in order; empty for one that has none.
    animations: Vec<String>,
    /// Those that end far from where they start: a recording, not a loop.
    open: BTreeSet<usize>,
    /// Where every node is from its parent. The key is the names from the top down to
    /// it: a clip finds its bones by them.
    bones: HashMap<String, [f32; 3]>,
    /// The nodes that the animations move.
    moved: BTreeSet<String>,
}

/// A file to take clips from, and the model of the graph when it is another file.
#[derive(Clone, Debug, Default)]
pub struct ClipFiles {
    pub file: ClipFile,
    pub model: Option<ClipFile>,
}

/// What is asked for the new clips; what is not is decided by looking at the files.
#[derive(Clone, Copy, Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct ClipOptions {
    pub retarget: Option<bool>,
    pub root_motion: Option<bool>,
}

impl ClipFile {
    /// `scale`: the one of the import settings, which the model has in the game.
    pub fn read(content: &Path, path: &str, scale: f32) -> anyhow::Result<Self> {
        let mut file = std::fs::File::open(content.join(path))?;
        let mut bytes = Vec::new();
        file.by_ref().take(20).read_to_end(&mut bytes)?;
        // The JSON of a GLB comes first: meshes and textures, after it, can be hundreds of megabytes.
        let left = match bytes.get(12..16) {
            Some(size) if bytes.starts_with(b"glTF") => u32::from_le_bytes(size.try_into()?).into(),
            _ => u64::MAX,
        };
        file.by_ref().take(left).read_to_end(&mut bytes)?;
        let doc = oxide_project::gltf::parse_document(&bytes)?;
        // Of the movement only the first and the last pose are read, wherever they are.
        let folder = content.join(path).parent().map(Path::to_owned).unwrap_or_default();
        let after_json = bytes.len() as u64 + 8;
        let mut read = |buffer: usize, at: u64| {
            let mut quat = [0; 16];
            let mut other;
            let (from, at) = match doc["buffers"][buffer]["uri"].as_str() {
                None => (&mut file, after_json + at),
                Some(uri) if !uri.starts_with("data:") => {
                    other = std::fs::File::open(folder.join(uri)).ok()?;
                    (&mut other, at)
                }
                Some(_) => return None,
            };
            from.seek(SeekFrom::Start(at)).ok()?;
            from.read_exact(&mut quat).ok()?;
            Some(std::array::from_fn(|k| f32::from_le_bytes(std::array::from_fn(|b| quat[k * 4 + b]))))
        };
        let count = doc["animations"].as_array().map_or(0, Vec::len);
        let open = (0..count).filter(|index| ends_elsewhere(&doc, *index, &mut read)).collect();
        Ok(Self { open, ..Self::of(path, &doc, scale) })
    }

    fn of(path: &str, doc: &Value, scale: f32) -> Self {
        let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let nodes = list(&doc["nodes"]);
        let mut parents = vec![None; nodes.len()];
        for (index, node) in nodes.iter().enumerate() {
            for child in list(&node["children"]).iter().filter_map(Value::as_u64) {
                if let Some(parent) = parents.get_mut(child as usize) {
                    *parent = Some(index);
                }
            }
        }
        let place = |node: usize| {
            // The limit is for a broken file, whose nodes hang from each other in a circle.
            let mut names: Vec<String> = std::iter::successors(Some(node), |node| parents[*node])
                .take(256)
                .map(|node| nodes[node]["name"].as_str().map_or_else(|| format!("GltfNode{node}"), str::to_owned))
                .collect();
            names.reverse();
            names.join("/")
        };
        let rest = |node: &Value| {
            let at = node["translation"].as_array().map(Vec::as_slice).or_else(|| node["matrix"].as_array()?.get(12..15));
            let mut out = [0.0; 3];
            for (out, x) in out.iter_mut().zip(at.into_iter().flatten().filter_map(Value::as_f64)) {
                *out = x as f32 * scale;
            }
            out
        };
        let animations = list(&doc["animations"]);
        let moved = animations.iter().flat_map(|animation| list(&animation["channels"])).filter_map(|channel| channel["target"]["node"].as_u64());
        let moved: BTreeSet<usize> = moved.map(|node| node as usize).filter(|node| *node < nodes.len()).collect();
        Self {
            path: path.to_owned(),
            animations: animations.iter().map(|animation| animation["name"].as_str().unwrap_or_default().to_owned()).collect(),
            open: BTreeSet::new(),
            bones: nodes.iter().enumerate().map(|(index, node)| (place(index), rest(node))).collect(),
            moved: moved.into_iter().map(place).collect(),
        }
    }

    /// The animation that a source means after its `#`, found as the game does: by name (the
    /// last one, if more have it), then by number.
    fn animation(&self, source: &str) -> Option<usize> {
        self.animations.iter().rposition(|name| name == source).or_else(|| source.parse().ok().filter(|index| *index < self.animations.len()))
    }

    /// What to write after the `#`: the name, or the number where the name would not find it.
    fn source(&self, index: usize) -> String {
        let name = &self.animations[index];
        let found = !name.is_empty() && !name.contains('#') && self.animation(name) == Some(index);
        if found { name.clone() } else { index.to_string() }
    }

    /// The name of a new clip: that of the animation, or of the file when it says nothing.
    fn clip_name(&self, index: usize) -> String {
        let name = self.animations[index].trim();
        if !says_nothing(name) {
            return name.to_owned();
        }
        let file = self.path.rsplit('/').next().unwrap_or(&self.path);
        let file = file.rsplit_once('.').map_or(file, |(name, _)| name);
        let alone = self.animations.iter().filter(|name| says_nothing(name)).count() == 1;
        if alone { file.to_owned() } else { format!("{file} {}", index + 1) }
    }

    /// The clips play on `model` as they are: the bones that they move are there, under the same
    /// parents and at the same place from them. The same length is not enough: with other axes
    /// the rotations of a clip mean something else. A few can differ, props or bones for IK that
    /// only one of the two has; the root and the hips are where the pose of the file puts them.
    fn fits(&self, model: &ClipFile) -> bool {
        let length = |at: [f32; 3]| at.iter().map(|x| x * x).sum::<f32>().sqrt();
        let both: Vec<([f32; 3], [f32; 3])> = self.moved.iter().filter_map(|bone| Some((self.bones[bone], *model.bones.get(bone)?))).collect();
        let missing = self.moved.len() - both.len();
        let elsewhere = both.iter().filter(|(a, b)| length(std::array::from_fn(|i| a[i] - b[i])) > 0.001 + 0.01 * length(*a).max(length(*b))).count();
        let few = self.moved.len() / 10;
        !self.moved.is_empty() && missing <= few && elsewhere <= few + 2
    }
}

/// The last pose of an animation is not the first one: some bones are turned by more than a
/// step from a pose to the next. The root and the hips do not count, who turns around can go
/// on turning. `read` gives a rotation of a buffer; what cannot be read is taken for a loop.
fn ends_elsewhere(doc: &Value, animation: usize, read: &mut dyn FnMut(usize, u64) -> Option<[f32; 4]>) -> bool {
    let animation = &doc["animations"][animation];
    let turned = animation["channels"].as_array().into_iter().flatten().filter(|channel| channel["target"]["path"] == "rotation").filter_map(|channel| {
        let number = |value: &Value| value.as_u64();
        let sampler = &animation["samplers"][number(&channel["sampler"])? as usize];
        let accessor = &doc["accessors"][number(&sampler["output"])? as usize];
        let view = &doc["bufferViews"][number(&accessor["bufferView"])? as usize];
        let count = number(&accessor["count"])?;
        if accessor["componentType"] != 5126 || sampler["interpolation"] == "CUBICSPLINE" || count < 2 {
            return None;
        }
        let start = number(&view["byteOffset"]).unwrap_or(0) + number(&accessor["byteOffset"]).unwrap_or(0);
        let step = number(&view["byteStride"]).unwrap_or(16);
        let buffer = number(&view["buffer"])? as usize;
        let (first, last) = (read(buffer, start)?, read(buffer, start + step * (count - 1))?);
        let same: f32 = first.iter().zip(last).map(|(a, b)| a * b).sum();
        Some(2.0 * same.abs().min(1.0).acos().to_degrees())
    });
    turned.filter(|degrees| *degrees > 12.0).count() > 2
}

/// The names that the programs give by themselves: "mixamo.com", "Take 001",
/// "Armature|mixamo.com|Layer0", or none.
fn says_nothing(name: &str) -> bool {
    name.split('|').all(|part| {
        let part = part.trim().to_lowercase();
        let word = part.trim_end_matches(|c: char| c.is_ascii_digit() || " ._".contains(c));
        match word {
            // Without a number it is what the character does.
            "take" => word != part,
            _ => ["", "mixamo.com", "armature", "armatureaction", "animation", "layer", "baselayer", "base layer"].contains(&word),
        }
    })
}

/// Adds the animations of a file that the graph does not have yet. Gives the names of the new
/// clips, which are the last ones.
pub fn add_clips(def: &mut AnimGraphDef, files: &ClipFiles, wanted: ClipOptions) -> Result<Vec<String>, String> {
    let file = &files.file;
    if file.animations.is_empty() {
        return Err(trf("\"{file}\" has no animations.", &[("file", &file.path)]));
    }
    let known: BTreeSet<usize> = def.clips.iter().filter_map(ClipDef::source_parts).filter(|(from, _)| *from == file.path).filter_map(|(_, name)| file.animation(name)).collect();
    // On other bones a clip does nothing, or bends them: the retarget makes it fit. On the same
    // ones it would only lose the bones that it does not know, like the fingers.
    let other = file.path != def.model && !files.model.as_ref().is_some_and(|model| file.fits(model));
    let retarget = wanted.retarget.unwrap_or(other);
    // With a root bone the movement on the ground is taken out of the pose, and without root
    // motion it is lost: a recording that crosses a room would walk on the spot. The clips made
    // for the character are left as they are, because the game often moves it by itself.
    let root_motion = wanted.root_motion.unwrap_or(other && !def.root_bone.is_empty());
    let mut added = Vec::new();
    for index in (0..file.animations.len()).filter(|index| !known.contains(index)) {
        let name = unique(&file.clip_name(index), def.clips.iter().map(|clip| clip.name.as_str()));
        added.push(name.clone());
        def.clips.push(ClipDef { name, source: format!("{}#{}", file.path, file.source(index)), looping: !file.open.contains(&index), retarget, root_motion, ..Default::default() });
    }
    if added.is_empty() {
        return Err(trf("All the animations of \"{file}\" are in the graph already.", &[("file", &file.path)]));
    }
    Ok(added)
}

/// Takes a clip out of the graph, if nothing needs it: there is no other to put in its place.
pub fn remove_clip(def: &mut AnimGraphDef, clip: usize) -> Result<(), String> {
    let Some(name) = def.clips.get(clip).map(|clip| clip.name.clone()) else { return Ok(()) };
    let mut without = def.clone();
    let removed = without.clips.remove(clip);
    let lost: Vec<&str> = removed.curves.iter().map(|curve| curve.name.as_str()).filter(|curve| !without.has_curve(curve) && def.param(curve).is_none()).collect();
    let plays = |motion: &Motion| motion.clips().contains(&name.as_str());
    let mut users = Vec::new();
    def.for_each_graph(|path, graph| {
        for node in &graph.nodes {
            let at = oxide_protocol::animation::path_text(path, &node.name);
            match &node.node {
                NodeKind::Play(play) if plays(&play.motion) => users.push(trf("the node \"{node}\"", &[("node", &at)])),
                // The pose that the difference is taken from.
                NodeKind::Additive(additive) if additive.reference.as_ref().is_some_and(|(clip, _)| *clip == name) => users.push(trf("the node \"{node}\"", &[("node", &at)])),
                NodeKind::StateMachine(machine) => {
                    let states = machine.states.iter().filter(|state| plays(&state.motion));
                    users.extend(states.map(|state| trf("the state \"{state}\"", &[("state", &format!("{at}/{}", state.name))])));
                }
                _ => {}
            }
            let read = node.node.params();
            for curve in lost.iter().filter(|curve| read.iter().any(|name| name == *curve)) {
                users.push(trf("the node \"{node}\" for its curve \"{curve}\"", &[("node", &at), ("curve", curve)]));
            }
        }
    });
    users.extend(def.motion_sets.iter().filter(|set| set.clips.iter().any(|part| part.clip == name)).map(|set| trf("the motion set \"{set}\"", &[("set", &set.name)])));
    if !users.is_empty() {
        let more = users.len().saturating_sub(4);
        users.truncate(4);
        let mut users = users.join(", ");
        if more > 0 {
            users = trf("{users} and {count} more", &[("users", &users), ("count", &more)]);
        }
        return Err(trf("\"{clip}\" is used by {users}: change that first.", &[("clip", &name), ("users", &users)]));
    }
    // A graph with a new error is not played any more, and once saved it does not load.
    let known = def.validate();
    if let Some(error) = without.validate().into_iter().find(|error| !known.contains(error)) {
        return Err(trf("Without \"{clip}\" the graph does not work: {error}", &[("clip", &name), ("error", &error)]));
    }
    *def = without;
    Ok(())
}

// ---- Places ------------------------------------------------------------------

/// What is drawn of an `.oxanim`: a graph, the states of a machine, or the plane of
/// a blend space.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub path: GraphPath,
    pub inside: Inside,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Inside {
    #[default]
    Graph,
    Machine(String),
    /// The blend space of a node, or of a state of a machine.
    Space { node: String, state: Option<String> },
}

impl Place {
    pub fn machine(path: GraphPath, name: &str) -> Self {
        Self { path, inside: Inside::Machine(name.to_owned()) }
    }

    /// The place with everything above it, from the main graph: name and place.
    pub fn trail(&self) -> Vec<(String, Self)> {
        let mut out = vec![(String::new(), Self::default())];
        for (i, (machine, state)) in self.path.iter().enumerate() {
            out.push((machine.clone(), Self::machine(self.path[..i].to_vec(), machine)));
            out.push((state.clone(), Self { path: self.path[..=i].to_vec(), inside: Inside::Graph }));
        }
        match &self.inside {
            Inside::Graph => {}
            Inside::Machine(name) => out.push((name.clone(), self.clone())),
            Inside::Space { node, state } => {
                if let Some(state) = state {
                    out.push((node.clone(), Self::machine(self.path.clone(), node)));
                    out.push((state.clone(), self.clone()));
                } else {
                    out.push((node.clone(), self.clone()));
                }
            }
        }
        out
    }

    /// `Body/Combat`: as it is written for the control API. Empty: the main graph.
    pub fn text(&self) -> String {
        self.trail().iter().skip(1).map(|(name, _)| name.as_str()).collect::<Vec<_>>().join("/")
    }

    /// The place written as in [`Self::text`], if the definition has it.
    pub fn find(def: &AnimGraphDef, text: &str) -> Option<Self> {
        let mut here = Self::default();
        for name in text.split('/').filter(|part| !part.is_empty()) {
            here = here.enter(def, name)?;
        }
        Some(here)
    }

    /// Goes into a node of the graph, or into a state of the machine.
    pub fn enter(&self, def: &AnimGraphDef, name: &str) -> Option<Self> {
        match &self.inside {
            Inside::Graph => match &def.graph_at(&self.path)?.node(name)?.node {
                NodeKind::StateMachine(_) => Some(Self::machine(self.path.clone(), name)),
                NodeKind::Play(play) if is_space(&play.motion) => Some(Self { path: self.path.clone(), inside: Inside::Space { node: name.to_owned(), state: None } }),
                _ => None,
            },
            Inside::Machine(machine) => match &self.states(def)?.state(name)?.motion {
                Motion::Graph(_) => {
                    let mut path = self.path.clone();
                    path.push((machine.clone(), name.to_owned()));
                    Some(Self { path, inside: Inside::Graph })
                }
                motion if is_space(motion) => Some(Self { path: self.path.clone(), inside: Inside::Space { node: machine.clone(), state: Some(name.to_owned()) } }),
                _ => None,
            },
            Inside::Space { .. } => None,
        }
    }

    pub fn exists(&self, def: &AnimGraphDef) -> bool {
        match &self.inside {
            Inside::Graph => def.graph_at(&self.path).is_some(),
            Inside::Machine(_) => self.states(def).is_some(),
            Inside::Space { .. } => self.motion(def).is_some_and(is_space),
        }
    }

    /// The nearest place that is still there, going up.
    pub fn nearest(&self, def: &AnimGraphDef) -> Self {
        self.trail().into_iter().rev().map(|(_, place)| place).find(|place| place.exists(def)).unwrap_or_default()
    }

    pub fn graph<'a>(&self, def: &'a AnimGraphDef) -> Option<&'a PoseGraph> {
        if self.inside == Inside::Graph { def.graph_at(&self.path) } else { None }
    }

    pub fn graph_mut<'a>(&self, def: &'a mut AnimGraphDef) -> Option<&'a mut PoseGraph> {
        if self.inside == Inside::Graph { def.graph_at_mut(&self.path) } else { None }
    }

    /// The state machine that is drawn, or the one of the blend space.
    pub fn states<'a>(&self, def: &'a AnimGraphDef) -> Option<&'a StateMachineDef> {
        match &self.inside {
            Inside::Machine(name) | Inside::Space { node: name, state: Some(_) } => def.graph_at(&self.path)?.machine(name),
            _ => None,
        }
    }

    pub fn states_mut<'a>(&self, def: &'a mut AnimGraphDef) -> Option<&'a mut StateMachineDef> {
        match &self.inside {
            Inside::Machine(name) | Inside::Space { node: name, state: Some(_) } => def.graph_at_mut(&self.path)?.machine_mut(name),
            _ => None,
        }
    }

    /// The blend space that is drawn.
    pub fn motion<'a>(&self, def: &'a AnimGraphDef) -> Option<&'a Motion> {
        match &self.inside {
            Inside::Space { state: Some(state), .. } => Some(&self.states(def)?.state(state)?.motion),
            Inside::Space { node, state: None } => match &def.graph_at(&self.path)?.node(node)?.node {
                NodeKind::Play(play) => Some(&play.motion),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn motion_mut<'a>(&self, def: &'a mut AnimGraphDef) -> Option<&'a mut Motion> {
        match &self.inside {
            Inside::Space { state: Some(state), .. } => Some(&mut self.states_mut(def)?.states.iter_mut().find(|s| s.name == *state)?.motion),
            Inside::Space { node, state: None } => match &mut def.graph_at_mut(&self.path)?.node_mut(node)?.node {
                NodeKind::Play(play) => Some(&mut play.motion),
                _ => None,
            },
            _ => None,
        }
    }

    /// The same place after a node or a state of `at` changed its name.
    pub fn renamed(&self, at: &Self, old: &str, new: &str) -> Self {
        let mut out = self.clone();
        let depth = at.path.len();
        if out.path.len() < depth || out.path[..depth] != at.path[..] {
            return out;
        }
        let fix = |name: &mut String| {
            if name == old {
                *name = new.to_owned();
            }
        };
        match &at.inside {
            Inside::Graph => {
                if let Some((machine, _)) = out.path.get_mut(depth) {
                    fix(machine);
                } else if let Inside::Machine(node) | Inside::Space { node, .. } = &mut out.inside {
                    fix(node);
                }
            }
            Inside::Machine(of) => {
                if let Some((machine, state)) = out.path.get_mut(depth) {
                    if machine == of {
                        fix(state);
                    }
                } else if let Inside::Space { node, state: Some(state) } = &mut out.inside
                    && node == of
                {
                    fix(state);
                }
            }
            Inside::Space { .. } => {}
        }
        out
    }
}

pub fn is_space(motion: &Motion) -> bool {
    matches!(motion, Motion::BlendSpace1D { .. } | Motion::BlendSpace2D { .. })
}

// ---- Nodes ---------------------------------------------------------------------

/// The kinds of node the menu offers: name, group, what it does, icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewNode {
    Clip,
    BlendSpace1D,
    BlendSpace2D,
    StateMachine,
    Blend,
    Layer,
    Additive,
    Inertialization,
    RestPose,
    TwoBoneIk,
    LookAt,
    FootIk,
    MotionMatching,
}

impl NewNode {
    pub const ALL: [Self; 13] = [
        Self::Clip,
        Self::BlendSpace1D,
        Self::BlendSpace2D,
        Self::StateMachine,
        Self::MotionMatching,
        Self::RestPose,
        Self::Blend,
        Self::Layer,
        Self::Additive,
        Self::Inertialization,
        Self::TwoBoneIk,
        Self::LookAt,
        Self::FootIk,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Clip => "Clip",
            Self::BlendSpace1D => "Blend Space 1D",
            Self::BlendSpace2D => "Blend Space 2D",
            Self::StateMachine => "State Machine",
            Self::Blend => "Blend",
            Self::Layer => "Layer",
            Self::Additive => "Additive",
            Self::Inertialization => "Inertialization",
            Self::RestPose => "Rest Pose",
            Self::TwoBoneIk => "Two Bone IK",
            Self::LookAt => "Look At",
            Self::FootIk => "Feet on the Ground",
            Self::MotionMatching => "Motion Matching",
        }
    }

    pub fn category(self) -> &'static str {
        match self {
            Self::Clip | Self::BlendSpace1D | Self::BlendSpace2D | Self::StateMachine | Self::MotionMatching | Self::RestPose => "Poses",
            Self::Blend | Self::Layer | Self::Additive | Self::Inertialization => "Mix",
            Self::TwoBoneIk | Self::LookAt | Self::FootIk => "Correct",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Clip => "Plays an animation",
            Self::BlendSpace1D => "Animations along a line, mixed by a number: idle, walk and run by speed",
            Self::BlendSpace2D => "Animations on a plane, mixed by two numbers: aim up, down, left and right",
            Self::StateMachine => "States, each with its animation, and the transitions between them",
            Self::Blend => "Goes from a pose to another by a number, or by an on/off parameter",
            Self::Layer => "Puts a pose on some bones only: wave with an arm while walking",
            Self::Additive => "Adds what an animation changes on top of a pose: a hit, a breath",
            Self::Inertialization => "Turns the jumps of a pose into movements, without playing the old animation",
            Self::RestPose => "The model as it is in its file",
            Self::TwoBoneIk => "An arm or a leg reaches a target: a hand on a handle",
            Self::LookAt => "The head, and the back if you want, turn towards a target",
            Self::FootIk => "The feet rest on slopes and steps",
            Self::MotionMatching => "Finds in minutes of recorded movement the pose that goes where the character goes",
        }
    }

    /// The pins it has, to know whether it can take a pose.
    pub fn takes_a_pose(self) -> bool {
        !self.kind("").inputs().is_empty()
    }

    fn kind(self, clip: &str) -> NodeKind {
        let play = |motion| NodeKind::Play(PlayDef { motion, ..Default::default() });
        match self {
            Self::Clip => play(Motion::Clip(clip.to_owned())),
            Self::BlendSpace1D => play(Motion::BlendSpace1D { param: String::new(), points: vec![(0.0, clip.to_owned())] }),
            Self::BlendSpace2D => play(Motion::BlendSpace2D { x: String::new(), y: String::new(), points: vec![((0.0, 0.0), clip.to_owned())] }),
            Self::StateMachine => {
                let state = StateDef { name: "New State".into(), motion: Motion::Clip(clip.to_owned()), ..Default::default() };
                NodeKind::StateMachine(StateMachineDef { default_state: state.name.clone(), states: vec![state], transitions: Vec::new() })
            }
            Self::Blend | Self::Layer => NodeKind::Blend(BlendDef::default()),
            Self::Additive => NodeKind::Additive(AdditiveDef::default()),
            Self::Inertialization => NodeKind::Inertialization(InertializationDef::default()),
            Self::RestPose => NodeKind::RestPose,
            Self::TwoBoneIk => NodeKind::TwoBoneIk(TwoBoneIkDef::default()),
            Self::LookAt => NodeKind::LookAt(LookAtDef::default()),
            Self::FootIk => NodeKind::FootIk(FootIkDef::default()),
            Self::MotionMatching => NodeKind::MotionMatching(MotionMatchingDef::default()),
        }
    }
}

/// The first parameter that `fits`, or a new one: a node is never left without the
/// one it needs.
fn param_for(def: &mut AnimGraphDef, name: &str, value: ParamValue) -> String {
    // Two nodes seldom look at the same thing: a target is taken only by its name.
    let fits = |p: &&ParamDef| p.default.kind() == value.kind() && (p.name == name || value != ParamValue::Target);
    if let Some(param) = def.parameters.iter().find(fits) {
        return param.name.clone();
    }
    let index = add_param(def, value);
    let _ = rename_param(def, index, name);
    def.parameters[index].name.clone()
}

/// A number to drive a blend space with: the first there is, or a new one.
pub fn float_param(def: &mut AnimGraphDef, name: &str) -> String {
    param_for(def, name, ParamValue::Float(0.0))
}

/// A new node of a kind, ready to be used: with a clip, the parameters it needs,
/// and the bones that the names suggest. Gives its name.
pub fn add_node(def: &mut AnimGraphDef, place: &Place, new: NewNode, at: (f32, f32), bones: &[String]) -> Option<String> {
    let clip = def.clips.first().map(|clip| clip.name.clone()).unwrap_or_default();
    let mut kind = new.kind(&clip);
    match &mut kind {
        NodeKind::Play(PlayDef { motion: Motion::BlendSpace1D { param, .. }, .. }) => *param = param_for(def, "speed", ParamValue::Float(0.0)),
        NodeKind::Play(PlayDef { motion: Motion::BlendSpace2D { x, y, .. }, .. }) => {
            *x = param_for(def, "x", ParamValue::Float(0.0));
            y.clone_from(x);
        }
        NodeKind::Blend(blend) => {
            if new == NewNode::Layer {
                blend.mask = find_bone(bones, &["spine_01", "spine", "chest"]).into_iter().collect();
            }
        }
        NodeKind::LookAt(look) => {
            look.target = param_for(def, "look_at", ParamValue::Target);
            let neck = find_bone(bones, &["neck_01", "neck"]).map(|bone| (bone, 0.4));
            let head = find_bone(bones, &["Head"]).map(|bone| (bone, 0.6));
            look.bones = neck.into_iter().chain(head).collect();
        }
        NodeKind::TwoBoneIk(ik) => {
            ik.target = oxide_protocol::animation::IkTarget::Param(param_for(def, "hand", ParamValue::Target));
            for (slot, names) in [(&mut ik.root, ["upperarm_r", "rightarm"]), (&mut ik.mid, ["lowerarm_r", "rightforearm"]), (&mut ik.tip, ["hand_r", "righthand"])] {
                *slot = find_bone(bones, &names).unwrap_or_default();
            }
        }
        NodeKind::MotionMatching(matching) => {
            if def.motion_sets.is_empty() {
                add_motion_set(def);
            }
            matching.set.clone_from(&def.motion_sets[0].name);
        }
        NodeKind::FootIk(feet) => {
            if !bones.is_empty() && !bones.contains(&feet.pelvis) {
                feet.pelvis = find_bone(bones, &["pelvis", "hips"]).unwrap_or_default();
                for (leg, side) in feet.legs.iter_mut().zip(["left", "right"]) {
                    leg.thigh = find_bone(bones, &[&format!("{side}upleg")]).unwrap_or_default();
                    leg.calf = find_bone(bones, &[&format!("{side}leg")]).unwrap_or_default();
                    leg.foot = find_bone(bones, &[&format!("{side}foot")]).unwrap_or_default();
                }
            }
        }
        _ => {}
    }
    push_node(place.graph_mut(def)?, new.title(), kind, at)
}

/// A motion set with a free name and all the clips, to take out what does not belong.
pub fn new_motion_set(def: &AnimGraphDef) -> MotionSetDef {
    let name = unique("Movement", def.motion_sets.iter().map(|set| set.name.as_str()));
    let clips = def.clips.iter().map(|clip| SetClipDef { clip: clip.name.clone(), ..Default::default() }).collect();
    MotionSetDef { name, clips, ..Default::default() }
}

/// Adds [`new_motion_set`]. Gives its index.
pub fn add_motion_set(def: &mut AnimGraphDef) -> usize {
    let set = new_motion_set(def);
    def.motion_sets.push(set);
    def.motion_sets.len() - 1
}

/// Adds a set that has its name already: the nodes find a set by it, so it must be free.
pub fn push_motion_set(def: &mut AnimGraphDef, mut set: MotionSetDef) -> Result<(), String> {
    set.name = set.name.trim().to_owned();
    check_set_name(def, None, &set.name)?;
    def.motion_sets.push(set);
    Ok(())
}

/// `own`: the set that takes the name, when it is there already.
fn check_set_name(def: &AnimGraphDef, own: Option<usize>, name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("A motion set needs a name.".into());
    }
    if def.motion_sets.iter().enumerate().any(|(i, other)| Some(i) != own && other.name == name) {
        return Err(format!("A motion set named \"{name}\" already exists."));
    }
    Ok(())
}

/// The nodes that search a set keep it.
pub fn rename_motion_set(def: &mut AnimGraphDef, set: usize, name: &str) -> Result<(), String> {
    let name = name.trim();
    check_set_name(def, Some(set), name)?;
    let Some(own) = def.motion_sets.get_mut(set) else { return Ok(()) };
    let old = std::mem::replace(&mut own.name, name.to_owned());
    def.for_each_motion_set(|text| {
        if *text == old {
            *text = name.to_owned();
        }
    });
    Ok(())
}

pub fn remove_motion_set(def: &mut AnimGraphDef, set: usize) -> Result<(), String> {
    let Some(name) = def.motion_sets.get(set).map(|set| set.name.clone()) else { return Ok(()) };
    let mut used = false;
    def.for_each_motion_set(|text| used |= *text == name);
    if used {
        return Err(format!("A Motion Matching node searches \"{name}\": change that first."));
    }
    def.motion_sets.remove(set);
    Ok(())
}

/// Changes the name of a tag on a part of a clip. When no other part has the old one, the
/// nodes that ask for it follow.
pub fn rename_tag(def: &mut AnimGraphDef, set: usize, clip: usize, tag: usize, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A tag needs a name.".into());
    }
    let own = def.motion_sets.get_mut(set).and_then(|set| set.clips.get_mut(clip)).and_then(|clip| clip.tags.get_mut(tag));
    let Some(own) = own else { return Ok(()) };
    let old = std::mem::replace(&mut own.name, name.to_owned());
    follow_tag(def, set, &old, Some(name));
    Ok(())
}

/// Removes a tag from a part of a clip, and what asks for it when no other part has it.
pub fn remove_tag(def: &mut AnimGraphDef, set: usize, clip: usize, tag: usize) {
    let part = def.motion_sets.get_mut(set).and_then(|set| set.clips.get_mut(clip));
    if let Some(part) = part.filter(|part| tag < part.tags.len()) {
        let old = part.tags.remove(tag);
        follow_tag(def, set, &old.name, None);
    }
}

/// Takes a clip out of a set, and what asks for the tags that only it had.
pub fn remove_set_clip(def: &mut AnimGraphDef, set: usize, clip: usize) {
    let own = def.motion_sets.get_mut(set);
    if let Some(own) = own.filter(|own| clip < own.clips.len()) {
        for old in own.clips.remove(clip).tags {
            follow_tag(def, set, &old.name, None);
        }
    }
}

/// After a part of a set has lost the tag `old`: a rule that asks for a tag that no part has
/// is not valid, so it takes the new name or goes away.
fn follow_tag(def: &mut AnimGraphDef, set: usize, old: &str, new: Option<&str>) {
    let set = &def.motion_sets[set];
    if set.tags().contains(&old) {
        return;
    }
    // The search never goes where the tag is "never": no rule can ask for it.
    let new = new.filter(|new| set.tags().contains(new));
    let name = set.name.clone();
    def.for_each_graph_mut(|graph| {
        for node in &mut graph.nodes {
            if let NodeKind::MotionMatching(matching) = &mut node.node
                && matching.set == name
            {
                match new {
                    Some(new) => matching.rules.iter_mut().filter(|rule| rule.tag == old).for_each(|rule| rule.tag = new.to_owned()),
                    None => matching.rules.retain(|rule| rule.tag != old),
                }
            }
        }
    });
}

/// The bone with one of these names, whatever its prefix (`mixamorig:Hips`). While the
/// model is not known yet, the first name: the one of the engine's Mannequin.
fn find_bone(bones: &[String], names: &[&str]) -> Option<String> {
    if bones.is_empty() {
        return names.first().map(|name| (*name).to_owned());
    }
    names.iter().find_map(|name| bones.iter().find(|bone| bone.rsplit(':').next().unwrap_or(bone).eq_ignore_ascii_case(name)).cloned())
}

/// A node that plays a clip.
pub fn add_clip_node(def: &mut AnimGraphDef, place: &Place, clip: &str, at: (f32, f32)) -> Option<String> {
    let kind = NodeKind::Play(PlayDef { motion: Motion::Clip(clip.to_owned()), ..Default::default() });
    push_node(place.graph_mut(def)?, clip, kind, at)
}

/// The pose of a node of the main graph, in the graph of a state.
pub fn add_saved_node(def: &mut AnimGraphDef, place: &Place, node: &str, at: (f32, f32)) -> Option<String> {
    push_node(place.graph_mut(def)?, node, NodeKind::SavedPose(SavedPoseDef { node: node.to_owned() }), at)
}

fn push_node(graph: &mut PoseGraph, name: &str, node: NodeKind, at: (f32, f32)) -> Option<String> {
    let name = unique(&name.replace('/', " "), graph.nodes.iter().map(|n| n.name.as_str()));
    graph.nodes.push(PoseNode { name: name.clone(), at: Some(at), node });
    if graph.node(&graph.output).is_none() {
        graph.output.clone_from(&name);
    }
    Some(name)
}

/// Gives a pose to a pin, or to the output (`pin` empty).
pub fn connect(graph: &mut PoseGraph, from: &str, to: &str, pin: &str) -> Result<(), String> {
    if to.is_empty() {
        graph.output = from.to_owned();
        return Ok(());
    }
    let slot = graph.node_mut(to).and_then(|node| node.node.input_mut(pin)).ok_or("This node takes no pose there.")?;
    let before = std::mem::replace(slot, from.to_owned());
    if graph.order_from(to).is_none() {
        if let Some(slot) = graph.node_mut(to).and_then(|node| node.node.input_mut(pin)) {
            *slot = before;
        }
        return Err("A node cannot take its own pose, not even through others.".into());
    }
    Ok(())
}

pub fn disconnect(graph: &mut PoseGraph, to: &str, pin: &str) {
    if let Some(slot) = graph.node_mut(to).and_then(|node| node.node.input_mut(pin)) {
        slot.clear();
    }
}

pub fn rename_node(def: &mut AnimGraphDef, place: &Place, old: &str, name: &str) -> Result<(), String> {
    let name = name.trim().to_owned();
    if name.is_empty() || name.contains('/') {
        return Err("A node needs a name, without \"/\".".into());
    }
    let graph = place.graph_mut(def).ok_or("This graph is not there any more.")?;
    if name != old && graph.node(&name).is_some() {
        return Err(format!("A node named \"{name}\" already exists in this graph."));
    }
    let Some(node) = graph.node_mut(old) else { return Ok(()) };
    node.name.clone_from(&name);
    for node in &mut graph.nodes {
        for pin in ["base", "pose"] {
            if let Some(slot) = node.node.input_mut(pin)
                && slot == old
            {
                slot.clone_from(&name);
            }
        }
    }
    if graph.output == old {
        graph.output.clone_from(&name);
    }
    if place.path.is_empty() {
        def.for_each_graph_mut(|graph| {
            for node in &mut graph.nodes {
                if let NodeKind::SavedPose(saved) = &mut node.node
                    && saved.node == old
                {
                    saved.node.clone_from(&name);
                }
            }
        });
    }
    Ok(())
}

/// Removes nodes. Who took the pose of one takes the pose that went into it, if there was one.
pub fn remove_nodes(def: &mut AnimGraphDef, place: &Place, names: &[String]) -> Result<(), String> {
    let main = place.path.is_empty();
    if main {
        let mut taken = None;
        def.for_each_graph(|_, graph| {
            for node in &graph.nodes {
                if let NodeKind::SavedPose(saved) = &node.node
                    && names.contains(&saved.node)
                {
                    taken = Some(saved.node.clone());
                }
            }
        });
        if let Some(node) = taken {
            return Err(format!("A state takes the saved pose of \"{node}\": change that first."));
        }
    }
    let graph = place.graph_mut(def).ok_or("This graph is not there any more.")?;
    if names.len() >= graph.nodes.len() {
        return Err("A graph needs at least one node.".into());
    }
    for name in names {
        let Some(index) = graph.nodes.iter().position(|n| n.name == *name) else { continue };
        let node = graph.nodes.remove(index);
        let through = node.node.inputs().first().map(|(_, from)| (*from).to_owned()).unwrap_or_default();
        for other in &mut graph.nodes {
            for pin in ["base", "pose"] {
                if let Some(slot) = other.node.input_mut(pin)
                    && slot == name
                {
                    slot.clone_from(&through);
                }
            }
        }
        if graph.output == *name {
            graph.output = through;
        }
    }
    if graph.node(&graph.output).is_none() {
        graph.output = graph.nodes[0].name.clone();
    }
    Ok(())
}

/// The chosen nodes and what connects them, as a graph.
pub fn copy_nodes(graph: &PoseGraph, names: &[String]) -> PoseGraph {
    let mut nodes: Vec<PoseNode> = graph.nodes.iter().filter(|n| names.contains(&n.name)).cloned().collect();
    for node in &mut nodes {
        for pin in ["base", "pose"] {
            if let Some(slot) = node.node.input_mut(pin)
                && !names.contains(slot)
            {
                slot.clear();
            }
        }
    }
    PoseGraph { output: nodes.first().map(|n| n.name.clone()).unwrap_or_default(), nodes, comments: Vec::new() }
}

/// Puts copied nodes in a graph, with names of their own, moved by `by`. Gives their names.
pub fn paste_nodes(graph: &mut PoseGraph, copied: &PoseGraph, by: (f32, f32)) -> Vec<String> {
    let mut names: Vec<(String, String)> = Vec::new();
    for node in &copied.nodes {
        let taken: Vec<&str> = graph.nodes.iter().map(|n| n.name.as_str()).chain(names.iter().map(|(_, new)| new.as_str())).collect();
        let new = unique(&node.name, taken.iter().copied());
        names.push((node.name.clone(), new));
    }
    for (node, (_, name)) in copied.nodes.iter().zip(&names) {
        let mut node = node.clone();
        node.name.clone_from(name);
        node.at = node.at.map(|(x, y)| (x + by.0, y + by.1));
        for pin in ["base", "pose"] {
            if let Some(slot) = node.node.input_mut(pin) {
                *slot = names.iter().find(|(old, _)| old == slot).map(|(_, new)| new.clone()).unwrap_or_default();
            }
        }
        graph.nodes.push(node);
    }
    names.into_iter().map(|(_, new)| new).collect()
}

// ---- Tests ---------------------------------------------------------------------

/// The sensible test for a parameter just chosen in a condition.
pub fn default_test(value: ParamValue) -> Test {
    match value {
        ParamValue::Float(_) => Test::Greater(0.5),
        ParamValue::Bool(_) => Test::IsTrue,
        ParamValue::Trigger | ParamValue::Target => Test::Triggered,
    }
}

/// The possible tests for a parameter.
pub fn tests_for(value: ParamValue) -> Vec<Test> {
    match value {
        ParamValue::Float(_) => vec![Test::Greater(0.5), Test::Less(0.5)],
        ParamValue::Bool(_) => vec![Test::IsTrue, Test::IsFalse],
        ParamValue::Trigger => vec![Test::Triggered],
        ParamValue::Target => Vec::new(),
    }
}

// ---- States -----------------------------------------------------------------

/// A new state. The first one of a machine is where it starts. Gives its name.
pub fn add_state(machine: &mut StateMachineDef, name: &str, motion: Motion, at: Option<(f32, f32)>) -> String {
    let name = unique(&name.replace('/', " "), machine.states.iter().map(|state| state.name.as_str()));
    if machine.states.is_empty() {
        machine.default_state.clone_from(&name);
    }
    machine.states.push(StateDef { name: name.clone(), motion, at, ..Default::default() });
    name
}

pub fn rename_state(machine: &mut StateMachineDef, old: &str, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name == ANY_STATE || name.contains('/') {
        return Err("A state needs a name, without \"/\".".into());
    }
    if name != old && machine.state(name).is_some() {
        return Err(format!("A state named \"{name}\" already exists in this state machine."));
    }
    let ends = machine.transitions.iter_mut().flat_map(|t| [&mut t.from, &mut t.to]);
    for slot in ends.chain(machine.states.iter_mut().map(|s| &mut s.name)).chain([&mut machine.default_state]) {
        if slot == old {
            *slot = name.to_owned();
        }
    }
    Ok(())
}

/// Removes states and the transitions that touch them. The last one is not removed:
/// a machine without states is not valid.
pub fn remove_states(machine: &mut StateMachineDef, names: &[String]) -> Result<(), String> {
    if machine.states.iter().all(|state| names.contains(&state.name)) {
        return Err("A state machine needs at least one state.".into());
    }
    machine.states.retain(|state| !names.contains(&state.name));
    machine.transitions.retain(|transition| !names.contains(&transition.from) && !names.contains(&transition.to));
    if names.contains(&machine.default_state) {
        machine.default_state = machine.states[0].name.clone();
    }
    Ok(())
}

/// What a new state plays: `kind` is the name in the menu.
pub fn motion_of_kind(def: &mut AnimGraphDef, kind: &str, clip: &str) -> Motion {
    match kind {
        "Blend Space" => Motion::BlendSpace1D { param: param_for(def, "speed", ParamValue::Float(0.0)), points: vec![(0.0, clip.to_owned())] },
        "Graph" => {
            let mut state = StateDef { motion: Motion::Clip(clip.to_owned()), ..Default::default() };
            state_to_graph(&mut state);
            state.motion
        }
        _ => Motion::Clip(clip.to_owned()),
    }
}

/// What a state plays becomes the first node of a graph of its own, to add others around it.
pub fn state_to_graph(state: &mut StateDef) {
    if matches!(state.motion, Motion::Graph(_)) {
        return;
    }
    let motion = std::mem::take(&mut state.motion);
    let name = match &motion {
        Motion::Clip(clip) if !clip.is_empty() => clip.replace('/', " "),
        _ => "Animation".to_owned(),
    };
    let node = NodeKind::Play(PlayDef { motion, sync: std::mem::take(&mut state.sync), ..Default::default() });
    state.motion = Motion::Graph(PoseGraph { nodes: vec![PoseNode { name: name.clone(), at: Some((0.0, 0.0)), node }], output: name, comments: Vec::new() });
}

// ---- Transitions ------------------------------------------------------------

/// A transition between two states ([`ANY_STATE`] too), at the end of the clip.
pub fn add_transition(machine: &mut StateMachineDef, from: &str, to: &str) -> Result<usize, String> {
    if machine.state(to).is_none() || (from != ANY_STATE && machine.state(from).is_none()) {
        return Err("A transition goes from a state to another.".into());
    }
    machine.transitions.push(TransitionDef { from: from.to_owned(), to: to.to_owned(), exit_time: Some(0.9), ..Default::default() });
    Ok(machine.transitions.len() - 1)
}

/// Removes a condition. A transition without conditions fires at the end of the state.
pub fn remove_condition(transition: &mut TransitionDef, condition: usize) {
    transition.when.remove(condition);
    ensure_fires(transition);
}

/// A transition without conditions and without `exit_time` is not valid.
pub fn ensure_fires(transition: &mut TransitionDef) {
    if transition.when.is_empty() && transition.exit_time.is_none() {
        transition.exit_time = Some(0.9);
    }
}

// ---- Parameters -------------------------------------------------------------

pub fn add_param(def: &mut AnimGraphDef, value: ParamValue) -> usize {
    let name = unique(value.kind(), def.parameters.iter().map(|param| param.name.as_str()));
    def.parameters.push(ParamDef { name, default: value });
    def.parameters.len() - 1
}

pub fn rename_param(def: &mut AnimGraphDef, param: usize, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A parameter needs a name.".into());
    }
    if def.parameters.iter().enumerate().any(|(i, other)| i != param && other.name == name) {
        return Err(format!("A parameter named \"{name}\" already exists."));
    }
    let old = std::mem::replace(&mut def.parameters[param].name, name.to_owned());
    def.for_each_param(|text| {
        if *text == old {
            *text = name.to_owned();
        }
    });
    Ok(())
}

/// What uses a parameter: the path of a node, of a state, `from → to` of a transition.
pub fn users_of(def: &AnimGraphDef, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    def.for_each_graph(|path, graph| {
        for node in &graph.nodes {
            let at = oxide_protocol::animation::path_text(path, &node.name);
            if let NodeKind::StateMachine(machine) = &node.node {
                for state in &machine.states {
                    if state.speed_param == name || state.motion.params().contains(&name) {
                        out.push(state.name.clone());
                    }
                }
                for transition in &machine.transitions {
                    if transition.when.iter().any(|condition| condition.param == name) {
                        out.push(format!("{} → {}", transition.from, transition.to));
                    }
                }
            } else if node.node.params().iter().any(|param| *param == name) {
                out.push(at);
            }
        }
    });
    out
}

/// Removes the parameter, with the conditions and the rules on tags that use it. If a blend space or a
/// target needs it, it is refused: there is no sensible value to put in its place.
pub fn remove_param(def: &mut AnimGraphDef, param: usize) -> Result<(), String> {
    let name = def.parameters[param].name.clone();
    let mut needed = None;
    def.for_each_graph(|_, graph| {
        for node in &graph.nodes {
            let by = match &node.node {
                NodeKind::Play(play) if play.motion.params().contains(&name.as_str()) => Some(node.name.clone()),
                NodeKind::LookAt(look) if look.target == name => Some(node.name.clone()),
                NodeKind::TwoBoneIk(ik) if ik.target == oxide_protocol::animation::IkTarget::Param(name.clone()) => Some(node.name.clone()),
                NodeKind::StateMachine(machine) => machine.states.iter().find(|s| s.motion.params().contains(&name.as_str())).map(|s| s.name.clone()),
                _ => None,
            };
            needed = needed.take().or(by);
        }
    });
    if let Some(by) = needed {
        return Err(format!("\"{by}\" needs \"{name}\": give it another parameter first."));
    }
    def.parameters.remove(param);
    def.for_each_graph_mut(|graph| {
        for node in &mut graph.nodes {
            match &mut node.node {
                NodeKind::StateMachine(machine) => {
                    for transition in &mut machine.transitions {
                        transition.when.retain(|condition| condition.param != name);
                        ensure_fires(transition);
                    }
                }
                NodeKind::MotionMatching(matching) => matching.rules.retain(|rule| rule.param != name),
                _ => {}
            }
        }
    });
    def.for_each_param(|text| {
        if *text == name {
            text.clear();
        }
    });
    Ok(())
}

pub fn condition_for(param: &ParamDef) -> Condition {
    Condition { param: param.name.clone(), test: default_test(param.default) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::animation::{CurveDef, SetTagDef, TagRule};
    use serde_json::json;

    fn bones() -> Vec<String> {
        ["pelvis", "spine_01", "neck_01", "Head", "upperarm_r", "lowerarm_r", "hand_r", "thigh_l", "calf_l", "foot_l", "thigh_r", "calf_r", "foot_r"].map(str::to_owned).to_vec()
    }

    fn graph() -> AnimGraphDef {
        let mut def = AnimGraphDef::from_ron(&new_graph("a.glb", &["Idle".into(), "Run".into()]).unwrap()).unwrap();
        add_param(&mut def, ParamValue::Float(0.0));
        add_param(&mut def, ParamValue::Trigger);
        let condition = condition_for(&def.parameters[1]);
        let machine = body(&mut def);
        add_state(machine, "New State", Motion::Clip("Run".into()), None);
        let t = add_transition(machine, "Idle", "New State").unwrap();
        machine.transitions[t].when.push(condition);
        def
    }

    /// A model whose bones hang one from the other, each at 1 from the one above by `scale`.
    fn file(path: &str, bones: &[&str], animations: &[Option<&str>], scale: f32) -> ClipFile {
        let node = |(i, name): (usize, &&str)| json!({ "name": name, "translation": [0.0, 1.0, 0.0], "children": if i + 1 < bones.len() { vec![i + 1] } else { vec![] } });
        let channels: Vec<Value> = (0..bones.len()).map(|node| json!({ "sampler": 0, "target": { "node": node, "path": "rotation" } })).collect();
        let animation = |name: &Option<&str>| match name {
            Some(name) => json!({ "name": name, "channels": channels }),
            None => json!({ "channels": channels }),
        };
        let doc = json!({
            "nodes": bones.iter().enumerate().map(node).collect::<Vec<_>>(),
            "animations": animations.iter().map(animation).collect::<Vec<_>>(),
        });
        ClipFile::of(path, &doc, scale)
    }

    const CHAIN: [&str; 6] = ["root", "pelvis", "spine_01", "spine_02", "neck_01", "Head"];

    #[test]
    fn the_clips_of_a_file_come_in_once() {
        let mut def = graph();
        let own = file("a.glb", &CHAIN, &[Some("Idle"), Some("Run"), Some("Jump")], 1.0);
        let files = ClipFiles { file: own.clone(), model: None };
        assert_eq!(add_clips(&mut def, &files, ClipOptions::default()).unwrap(), ["Jump"]);
        assert!(def.clips.iter().all(|clip| !clip.retarget && !clip.root_motion));
        assert!(add_clips(&mut def, &files, ClipOptions::default()).unwrap_err().contains("already"));
        // Names that are taken, that two animations have, that are not there, that cannot be a source.
        let names = [Some("Idle"), Some("Walk"), Some("Walk"), None, Some("a#b")];
        let files = ClipFiles { file: file("moves/more.glb", &CHAIN, &names, 1.0), model: Some(own) };
        def.clips.push(ClipDef { name: "Mine".into(), source: "moves/more.glb#3".into(), ..Default::default() });
        assert_eq!(add_clips(&mut def, &files, ClipOptions::default()).unwrap(), ["Idle 2", "Walk", "Walk 2", "a#b"]);
        let sources: Vec<&str> = def.clips[def.clips.len() - 4..].iter().map(|clip| clip.source.as_str()).collect();
        assert_eq!(sources, ["moves/more.glb#Idle", "moves/more.glb#1", "moves/more.glb#Walk", "moves/more.glb#4"]);
        assert!(add_clips(&mut def, &files, ClipOptions::default()).is_err(), "each one is found again by its source");
        valid(&def);
        let still = ClipFiles { file: file("chair.glb", &CHAIN, &[], 1.0), model: None };
        assert!(add_clips(&mut def, &still, ClipOptions::default()).unwrap_err().contains("no animations"));
        // Without a name, that of the file.
        assert_eq!(file("a/wave.glb", &CHAIN, &[None], 1.0).clip_name(0), "wave");
        assert_eq!(file("a/wave.glb", &CHAIN, &[None, None], 1.0).clip_name(1), "wave 2");
    }

    #[test]
    fn a_name_that_says_nothing_gives_way_to_the_file() {
        for name in ["", "mixamo.com", "mixamo.com.001", "Take 001", "take_2", "Armature|mixamo.com|Layer0", "Armature|Take 001|BaseLayer", "ArmatureAction.003", "Animation 1"] {
            assert!(says_nothing(name), "{name}");
        }
        for name in ["Idle", "Take", "Take Off", "Armature|Walk", "Armature|Walk|BaseLayer", "Run 2", "Layering", "001 Wave"] {
            assert!(!says_nothing(name), "{name}");
        }
        let mut def = graph();
        let own = file("a.glb", &CHAIN, &[Some("Idle")], 1.0);
        for (path, names, made, source) in [
            ("moves/Walking.glb", &[Some("mixamo.com")][..], "Walking", "moves/Walking.glb#mixamo.com"),
            ("other/Walking.glb", &[Some("Armature|mixamo.com|Layer0")], "Walking 2", "other/Walking.glb#Armature|mixamo.com|Layer0"),
            ("Jump.glb", &[Some("Wave"), Some("Take 001")], "Jump", "Jump.glb#Take 001"),
        ] {
            let files = ClipFiles { file: file(path, &CHAIN, names, 1.0), model: Some(own.clone()) };
            assert_eq!(add_clips(&mut def, &files, ClipOptions::default()).unwrap().last().unwrap(), made);
            assert_eq!(def.clip(made).unwrap().source, source);
        }
        valid(&def);
    }

    #[test]
    fn clips_of_another_skeleton_are_adapted() {
        let own = file("a.glb", &CHAIN, &[Some("Idle")], 1.0);
        let add = |bones: &[&str], scale: f32, root: &str, wanted: ClipOptions| {
            let mut def = graph();
            def.root_bone = root.into();
            let files = ClipFiles { file: file("b.glb", bones, &[Some("Wave")], scale), model: Some(own.clone()) };
            add_clips(&mut def, &files, wanted).unwrap();
            def.clips.last().map(|clip| (clip.retarget, clip.root_motion)).unwrap()
        };
        let auto = ClipOptions::default();
        assert_eq!(add(&CHAIN, 1.0, "root", auto), (false, false), "the same skeleton");
        assert_eq!(add(&CHAIN, 1.3, "root", auto), (true, true), "the same names on longer bones");
        assert_eq!(add(&["Hips", "Spine", "Neck", "Head"], 1.0, "root", auto), (true, true));
        assert_eq!(add(&["Hips", "Spine", "Neck", "Head"], 1.0, "", auto), (true, false), "nothing to move the character with");
        assert_eq!(add(&CHAIN, 1.0, "root", ClipOptions { retarget: Some(true), root_motion: Some(true) }), (true, true));
        assert_eq!(add(&CHAIN, 1.3, "root", ClipOptions { retarget: Some(false), root_motion: None }), (false, true));
    }

    #[test]
    fn bones_as_long_on_another_axis_are_other_bones() {
        let own = file("a.glb", &CHAIN, &[Some("Idle")], 1.0);
        let turned = |few: usize| {
            let mut other = file("b.glb", &CHAIN, &[Some("Wave")], 1.0);
            for depth in 1..=few {
                *other.bones.get_mut(&CHAIN[..depth].join("/")).unwrap() = [1.0, 0.0, 0.0];
            }
            other
        };
        assert!(turned(2).fits(&own), "the root and the hips can be anywhere");
        assert!(!turned(CHAIN.len()).fits(&own));
    }

    #[test]
    fn the_animations_of_a_model_are_read_from_its_file() {
        let content = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide_runtime/assets/mannequin");
        let read = ClipFile::read(&content, "Mannequin.glb", 1.0).unwrap();
        let open: Vec<&str> = read.open.iter().map(|index| read.animations[*index].as_str()).collect();
        assert_eq!(open, ["Jump_Start", "Jump_Land", "Death01"], "the others end in the pose they start from");
        assert!(read.animations.iter().any(|name| name == "Idle_Loop"), "{:?}", read.animations);
        assert!(read.fits(&read) && read.moved.len() > 20);
        assert!(!read.fits(&ClipFile::read(&content, "Mannequin.glb", 0.5).unwrap()));
    }

    #[test]
    fn a_clip_that_is_played_stays() {
        let mut def = graph();
        let used = remove_clip(&mut def, 0).unwrap_err();
        assert!(used.contains("the state \"Body/Idle\""), "{used}");
        add_clip_node(&mut def, &Place::default(), "Run", (0.0, 0.0)).unwrap();
        add_motion_set(&mut def);
        let used = remove_clip(&mut def, 1).unwrap_err();
        for user in ["the node \"Run\"", "the state \"Body/New State\"", "the motion set \"Movement\""] {
            assert!(used.contains(user), "{used}");
        }
        def.clips.push(ClipDef { name: "Wave".into(), source: "b.glb#Wave".into(), ..Default::default() });
        remove_clip(&mut def, 2).unwrap();
        assert!(def.clip("Wave").is_none() && def.clips.len() == 2);
        valid(&def);
    }

    #[test]
    fn a_clip_that_a_node_reads_stays() {
        let mut def = graph();
        let wave = ClipDef { name: "Wave".into(), source: "b.glb#Wave".into(), ..Default::default() };
        def.clips.push(ClipDef { curves: vec![CurveDef { name: "hold".into(), keys: vec![(0.0, 1.0)] }], ..wave.clone() });
        let name = add_node(&mut def, &Place::default(), NewNode::Additive, (0.0, 0.0), &bones()).unwrap();
        let additive = |def: &mut AnimGraphDef, reference: Option<(String, f32)>, weight_by: &str| {
            let NodeKind::Additive(additive) = &mut def.graph.node_mut(&name).unwrap().node else { panic!() };
            (additive.reference, additive.weight_by) = (reference, weight_by.to_owned());
        };
        connect(&mut def.graph, "Body", &name, "base").unwrap();
        connect(&mut def.graph, "Body", &name, "pose").unwrap();
        connect(&mut def.graph, &name, "", "").unwrap();
        // The pose that its difference is taken from.
        additive(&mut def, Some(("Wave".into(), 0.0)), "");
        valid(&def);
        let used = remove_clip(&mut def, 2).unwrap_err();
        assert!(used.contains(&format!("the node \"{name}\"")), "{used}");
        // A curve that no other clip has.
        additive(&mut def, None, "hold");
        valid(&def);
        let used = remove_clip(&mut def, 2).unwrap_err();
        assert!(used.contains(&name) && used.contains("\"hold\""), "{used}");
        assert_eq!(def.clips.len(), 3);
        def.clips[0].curves = def.clips[2].curves.clone();
        remove_clip(&mut def, 2).unwrap();
        valid(&def);
        // An error that was there already is no reason to keep a clip.
        def.clips.push(wave);
        additive(&mut def, None, "nobody");
        remove_clip(&mut def, 2).unwrap();
        assert_eq!(def.clips.len(), 2);
    }

    fn body(def: &mut AnimGraphDef) -> &mut StateMachineDef {
        def.graph.machine_mut("Body").unwrap()
    }

    fn valid(def: &AnimGraphDef) {
        assert_eq!(def.validate(), Vec::<String>::new());
    }

    #[test]
    fn what_the_interface_creates_is_valid() {
        valid(&graph());
        // Every node of the menu, one after the other on the output.
        let mut def = graph();
        let main = Place::default();
        for new in NewNode::ALL {
            let name = add_node(&mut def, &main, new, (0.0, 0.0), &bones()).unwrap();
            let output = def.graph.output.clone();
            let pins: Vec<&str> = def.graph.node(&name).unwrap().node.inputs().iter().map(|(pin, _)| *pin).collect();
            for (i, pin) in pins.iter().enumerate() {
                connect(&mut def.graph, if i == 0 { &output } else { "Body" }, &name, pin).unwrap();
            }
            connect(&mut def.graph, &name, "", "").unwrap();
            valid(&def);
            assert_eq!(new.takes_a_pose(), !pins.is_empty());
        }
    }

    #[test]
    fn renames_follow_the_references() {
        let mut def = graph();
        rename_state(body(&mut def), "New State", "Fast").unwrap();
        rename_param(&mut def, 1, "jump").unwrap();
        assert_eq!(body(&mut def).transitions[0].to, "Fast");
        assert_eq!(body(&mut def).transitions[0].when[0].param, "jump");
        valid(&def);
        assert!(rename_state(body(&mut def), "Fast", "Idle").is_err());
        assert!(rename_param(&mut def, 0, "jump").is_err());
        // A node, with who takes it, also from inside a state.
        let layer = add_node(&mut def, &Place::default(), NewNode::Layer, (0.0, 0.0), &bones()).unwrap();
        connect(&mut def.graph, "Body", &layer, "base").unwrap();
        connect(&mut def.graph, "Body", &layer, "pose").unwrap();
        state_to_graph(&mut body(&mut def).states[1]);
        let clip = add_clip_node(&mut def, &Place::default(), "Idle", (0.0, 0.0)).unwrap();
        let inside = Place::find(&def, "Body/Fast").unwrap();
        add_saved_node(&mut def, &inside, &clip, (0.0, 0.0)).unwrap();
        rename_node(&mut def, &Place::default(), "Body", "Legs").unwrap();
        rename_node(&mut def, &Place::default(), &clip, "Still").unwrap();
        assert!(def.graph.node(&layer).unwrap().node.inputs().iter().all(|(_, from)| *from == "Legs"));
        let inside = inside.renamed(&Place::default(), "Body", "Legs");
        assert_eq!(inside.text(), "Legs/Fast");
        let saved = &inside.graph(&def).unwrap().nodes[1].node;
        assert_eq!(*saved, NodeKind::SavedPose(SavedPoseDef { node: "Still".into() }));
        valid(&def);
        assert!(remove_nodes(&mut def, &Place::default(), &["Still".into()]).is_err(), "a state takes it");
    }

    #[test]
    fn removals_leave_a_valid_graph() {
        let mut def = graph();
        body(&mut def).transitions[0].exit_time = None;
        remove_param(&mut def, 1).unwrap();
        valid(&def);
        remove_states(body(&mut def), &["Idle".into()]).unwrap();
        assert!(body(&mut def).transitions.is_empty());
        valid(&def);
        assert!(remove_states(body(&mut def), &["New State".into()]).is_err());
        // A node in the middle: the pose goes on through.
        let feet = add_node(&mut def, &Place::default(), NewNode::FootIk, (0.0, 0.0), &bones()).unwrap();
        connect(&mut def.graph, "Body", &feet, "pose").unwrap();
        connect(&mut def.graph, &feet, "", "").unwrap();
        remove_nodes(&mut def, &Place::default(), &[feet]).unwrap();
        assert_eq!(def.graph.output, "Body");
        assert!(remove_nodes(&mut def, &Place::default(), &["Body".into()]).is_err());
    }

    #[test]
    fn a_circle_is_refused() {
        let mut def = graph();
        let a = add_node(&mut def, &Place::default(), NewNode::Inertialization, (0.0, 0.0), &[]).unwrap();
        let b = add_node(&mut def, &Place::default(), NewNode::Inertialization, (0.0, 0.0), &[]).unwrap();
        connect(&mut def.graph, &a, &b, "pose").unwrap();
        assert!(connect(&mut def.graph, &b, &a, "pose").is_err());
        assert_eq!(def.graph.node(&a).unwrap().node.inputs()[0].1, "", "as it was");
    }

    #[test]
    fn a_parameter_that_is_needed_stays() {
        let mut def = graph();
        body(&mut def).states[0].motion = Motion::BlendSpace1D { param: "float".into(), points: vec![(0.0, "Idle".into())] };
        assert!(remove_param(&mut def, 0).is_err());
        assert_eq!(def.parameters.len(), 2);
        assert_eq!(users_of(&def, "float"), ["Idle"]);
        assert_eq!(users_of(&def, "trigger"), ["Idle → New State"]);
    }

    #[test]
    fn places_are_written_and_found() {
        let mut def = graph();
        body(&mut def).states[0].motion = Motion::BlendSpace1D { param: "float".into(), points: vec![(0.0, "Idle".into())] };
        state_to_graph(&mut body(&mut def).states[1]);
        let inner = Place::find(&def, "Body/New State").unwrap();
        add_node(&mut def, &inner, NewNode::StateMachine, (0.0, 0.0), &[]).unwrap();
        for text in ["", "Body", "Body/Idle", "Body/New State", "Body/New State/State Machine"] {
            let place = Place::find(&def, text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(place.text(), text);
            assert!(place.exists(&def));
        }
        assert!(Place::find(&def, "Body/Nowhere").is_none());
        assert!(Place::find(&def, "Body/Idle").unwrap().motion(&def).is_some_and(is_space));
        // What was open is deleted: one step up.
        let deep = Place::find(&def, "Body/New State/State Machine").unwrap();
        remove_states(body(&mut def), &["New State".into()]).unwrap();
        assert_eq!(deep.nearest(&def).text(), "Body");
    }

    #[test]
    fn copies_have_names_of_their_own() {
        let mut def = graph();
        let feet = add_node(&mut def, &Place::default(), NewNode::FootIk, (10.0, 0.0), &bones()).unwrap();
        connect(&mut def.graph, "Body", &feet, "pose").unwrap();
        let copied = copy_nodes(&def.graph, &["Body".into(), feet.clone()]);
        let new = paste_nodes(&mut def.graph, &copied, (20.0, 20.0));
        assert_eq!(new, ["Body 2".to_owned(), format!("{feet} 2")]);
        let pasted = def.graph.node(&new[1]).unwrap();
        assert_eq!((pasted.node.inputs()[0].1, pasted.at), ("Body 2", Some((30.0, 20.0))));
        valid(&def);
    }

    #[test]
    fn a_motion_set_follows_its_name() {
        let mut def = graph();
        let name = add_node(&mut def, &Place::default(), NewNode::MotionMatching, (0.0, 0.0), &[]).unwrap();
        assert_eq!((def.motion_sets.len(), def.motion_sets[0].clips.len()), (1, def.clips.len()));
        rename_motion_set(&mut def, 0, "Walks").unwrap();
        let NodeKind::MotionMatching(matching) = &def.graph.node(&name).unwrap().node else { panic!() };
        assert_eq!(matching.set, "Walks");
        assert!(remove_motion_set(&mut def, 0).is_err(), "a node searches it");
        assert_eq!(add_motion_set(&mut def), 1);
        assert!(rename_motion_set(&mut def, 1, "Walks").is_err());
        remove_motion_set(&mut def, 1).unwrap();
        def.graph.output = name;
        valid(&def);
    }

    /// A node that uses the parts "low" of its set while the parameter "bool" is on. The first
    /// two clips have that tag.
    fn asks_for_low() -> AnimGraphDef {
        let mut def = graph();
        let name = add_node(&mut def, &Place::default(), NewNode::MotionMatching, (0.0, 0.0), &[]).unwrap();
        let param = add_param(&mut def, ParamValue::Bool(false));
        for part in &mut def.motion_sets[0].clips[..2] {
            part.tags.push(SetTagDef { name: "low".into(), from: 0.0, to: 1.0 });
        }
        let rule = TagRule { tag: "low".into(), param: def.parameters[param].name.clone() };
        let NodeKind::MotionMatching(matching) = &mut def.graph.node_mut(&name).unwrap().node else { panic!() };
        matching.rules.push(rule);
        def.graph.output = name;
        valid(&def);
        def
    }

    fn asked(def: &AnimGraphDef) -> Vec<&str> {
        let NodeKind::MotionMatching(matching) = &def.graph.node(&def.graph.output).unwrap().node else { panic!() };
        matching.rules.iter().map(|rule| rule.tag.as_str()).collect()
    }

    #[test]
    fn a_rule_goes_away_with_its_parameter() {
        let mut def = asks_for_low();
        let param = def.parameters.len() - 1;
        remove_param(&mut def, 0).unwrap();
        assert_eq!(asked(&def), ["low"], "another parameter");
        remove_param(&mut def, param - 1).unwrap();
        assert!(asked(&def).is_empty());
        valid(&def);
    }

    #[test]
    fn a_rule_follows_its_tag() {
        let mut def = asks_for_low();
        rename_tag(&mut def, 0, 0, 0, "crouch").unwrap();
        assert_eq!(asked(&def), ["low"], "the other clip still has it");
        rename_tag(&mut def, 0, 1, 0, " crouch ").unwrap();
        assert_eq!(asked(&def), ["crouch"]);
        valid(&def);
        assert!(rename_tag(&mut def, 0, 0, 0, " ").is_err());
        // The same tag in a set that the node does not search.
        let other = add_motion_set(&mut def);
        def.motion_sets[other].clips[0].tags.push(SetTagDef { name: "crouch".into(), ..Default::default() });
        rename_tag(&mut def, other, 0, 0, "slow").unwrap();
        assert_eq!(asked(&def), ["crouch"]);
        valid(&def);
    }

    #[test]
    fn a_rule_goes_away_with_the_last_part_that_has_its_tag() {
        let mut def = asks_for_low();
        remove_tag(&mut def, 0, 0, 0);
        assert_eq!(asked(&def), ["low"]);
        let mut never = def.clone();
        rename_tag(&mut never, 0, 1, 0, "never").unwrap();
        let mut taken_out = def.clone();
        remove_set_clip(&mut taken_out, 0, 1);
        remove_tag(&mut def, 0, 1, 0);
        for def in [def, never, taken_out] {
            assert!(asked(&def).is_empty());
            valid(&def);
        }
    }
}
