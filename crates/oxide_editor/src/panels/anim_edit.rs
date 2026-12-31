//! The edits to an animation graph (`.oxanim`) made from the interface: nodes,
//! states, transitions and parameters, with the references kept consistent. Data
//! only, no interface.

use oxide_protocol::animation::{
    ANY_STATE, AdditiveDef, AnimGraphDef, BlendDef, ClipDef, Condition, FootIkDef, GraphPath, InertializationDef, LookAtDef, Motion, MotionMatchingDef, MotionSetDef, NodeKind, ParamDef, ParamValue,
    PlayDef, PoseGraph, PoseNode, SavedPoseDef, SetClipDef, StateDef, StateMachineDef, Test, TransitionDef, TwoBoneIkDef,
};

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

/// A new motion set with all the clips, to take out what does not belong. Gives its index.
pub fn add_motion_set(def: &mut AnimGraphDef) -> usize {
    let name = unique("Movement", def.motion_sets.iter().map(|set| set.name.as_str()));
    let clips = def.clips.iter().map(|clip| SetClipDef { clip: clip.name.clone(), ..Default::default() }).collect();
    def.motion_sets.push(MotionSetDef { name, clips, ..Default::default() });
    def.motion_sets.len() - 1
}

/// The nodes that search a set keep it.
pub fn rename_motion_set(def: &mut AnimGraphDef, set: usize, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A motion set needs a name.".into());
    }
    if def.motion_sets.iter().enumerate().any(|(i, other)| i != set && other.name == name) {
        return Err(format!("A motion set named \"{name}\" already exists."));
    }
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

/// Removes the parameter and the conditions that use it. If a blend space or a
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
        for machine in graph.nodes.iter_mut().filter_map(|node| match &mut node.node {
            NodeKind::StateMachine(machine) => Some(machine),
            _ => None,
        }) {
            for transition in &mut machine.transitions {
                transition.when.retain(|condition| condition.param != name);
                ensure_fires(transition);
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
}
