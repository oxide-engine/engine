//! Basic retarget between humanoid skeletons.
//!
//! 1. **Roles**: the bones of each skeleton are recognised by name (conventions
//!    of another engine, Mixamo, Blender/Rigify, Unity): pelvis, spine chain,
//!    neck, head, clavicles, arms, legs, feet, toes. Chains
//!    of different length (5 vertebrae against 3) are paired
//!    proportionally.
//! 2. **Orientation**: from the rest poses the body axes
//!    (forward, right, up) of the two skeletons are derived, along with the rotation that takes one
//!    onto the other; for each limb bone, the rotation that aligns its rest
//!    direction (A-pose against T-pose).
//! 3. **Poses**: at each sample the global rotation of a source
//!    bone relative to rest is carried over to the target bone: the
//!    direction of the bones is the same, the twist follows the source.
//! 4. **Pelvis**: the displacement is scaled by the ratio of the pelvis
//!    heights. If the target has a root bone above the pelvis (root motion),
//!    the horizontal part goes to the root.
//!
//! Bones without a role (fingers, twist bones) stay at rest.

use crate::clip::RawClip;
use crate::skeleton::Skeleton;
use bevy::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Role {
    Hips,
    Spine,
    Neck,
    Head,
    Shoulder(Side),
    UpperArm(Side),
    LowerArm(Side),
    Hand(Side),
    UpperLeg(Side),
    LowerLeg(Side),
    Foot(Side),
    Toes(Side),
}

/// The name without common prefixes, in lowercase.
fn clean(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let lower = lower.rsplit(':').next().unwrap_or(&lower).to_owned();
    for prefix in ["def-", "def_", "bip01 ", "bip001 ", "b_", "j_", "bone_"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return rest.to_owned();
        }
    }
    lower
}

fn side_of(name: &str) -> (Option<Side>, String) {
    let n = name.to_owned();
    for (suffixes, side) in [(["_l", ".l", "-l", " l"], Side::Left), (["_r", ".r", "-r", " r"], Side::Right)] {
        for s in suffixes {
            if let Some(base) = n.strip_suffix(s) {
                return (Some(side), base.to_owned());
            }
        }
    }
    for (prefixes, side) in [(["left", "l_", "l."], Side::Left), (["right", "r_", "r."], Side::Right)] {
        for p in prefixes {
            if let Some(base) = n.strip_prefix(p) {
                return (Some(side), base.trim_start_matches(['_', ' ', '.']).to_owned());
            }
        }
    }
    (None, n)
}

/// The role of a bone from its name. `None` for fingers, twists, IK and accessories.
pub fn role_of(name: &str) -> Option<Role> {
    let cleaned = clean(name);
    if ["twist", "ik_", "ik ", "metacarpal", "thumb", "index", "middle", "ring", "pinky", "leaf", "end", "roll", "pole", "weapon", "prop", "socket"]
        .iter()
        .any(|w| cleaned.contains(w))
    {
        return None;
    }
    let (side, base) = side_of(&cleaned);
    let base = base.replace([' ', '_', '.'], "");
    match side {
        None => {
            if matches!(base.as_str(), "pelvis" | "hips" | "hip") {
                Some(Role::Hips)
            } else if base.starts_with("spine") || base.starts_with("chest") || base.starts_with("upperchest") || base == "torso" {
                Some(Role::Spine)
            } else if base.starts_with("neck") {
                Some(Role::Neck)
            } else if base == "head" {
                Some(Role::Head)
            } else {
                None
            }
        }
        Some(s) => Some(match base.as_str() {
            "clavicle" | "shoulder" | "collar" | "collarbone" => Role::Shoulder(s),
            "upperarm" | "arm" | "uparm" => Role::UpperArm(s),
            "lowerarm" | "forearm" | "elbow" => Role::LowerArm(s),
            "hand" | "wrist" => Role::Hand(s),
            "thigh" | "upleg" | "upperleg" | "leg_upper" | "hip" => Role::UpperLeg(s),
            "calf" | "leg" | "lowerleg" | "shin" | "knee" => Role::LowerLeg(s),
            "foot" | "ankle" => Role::Foot(s),
            "ball" | "toe" | "toes" | "toebase" => Role::Toes(s),
            _ => return None,
        }),
    }
}

/// The bones of a skeleton by role. Spine and neck are chains ordered
/// from the root upwards.
#[derive(Clone, Debug, Default)]
pub struct Humanoid {
    pub hips: Option<usize>,
    pub spine: Vec<usize>,
    pub neck: Vec<usize>,
    pub head: Option<usize>,
    pub limbs: Vec<(Role, usize)>,
}

impl Humanoid {
    pub fn detect(skeleton: &Skeleton) -> Self {
        let mut out = Self::default();
        // The second bone of a side with the same name in different conventions.
        let mut twice = Vec::new();
        let depth = |mut b: usize| {
            let mut d = 0;
            while let Some(p) = skeleton.bones[b].parent {
                d += 1;
                b = p;
            }
            d
        };
        for (i, bone) in skeleton.bones.iter().enumerate() {
            match role_of(&bone.name) {
                Some(Role::Hips) if out.hips.is_none() => out.hips = Some(i),
                Some(Role::Spine) => out.spine.push(i),
                Some(Role::Neck) => out.neck.push(i),
                Some(Role::Head) if out.head.is_none() => out.head = Some(i),
                Some(role) if !matches!(role, Role::Hips | Role::Head) => {
                    if !out.limbs.iter().any(|(r, _)| *r == role) {
                        out.limbs.push((role, i));
                    } else if matches!(role, Role::LowerLeg(_) | Role::Shoulder(_)) {
                        twice.push((role, i));
                    }
                }
                _ => {}
            }
        }
        // `Leg` is the calf where the thigh is `UpLeg` or `Thigh`. In a skeleton that calls
        // the calf `Shin` (SOMA) it is the thigh: the one above of two calves. In the same way
        // `Shoulder` is the arm where the clavicle is `Collar` (BVH from motion capture).
        for side in [Side::Left, Side::Right] {
            for (above, below, both) in [(Role::UpperLeg(side), Role::LowerLeg(side), Role::LowerLeg(side)), (Role::Shoulder(side), Role::UpperArm(side), Role::Shoulder(side))] {
                let missing = if both == above { below } else { above };
                let Some(second) = twice.iter().find(|(role, _)| *role == both).map(|(_, bone)| *bone) else { continue };
                let Some(first) = out.limb(both).filter(|_| out.limb(missing).is_none()) else { continue };
                let (upper, lower) = if skeleton.is_under(second, first) { (first, second) } else { (second, first) };
                if skeleton.is_under(lower, upper) {
                    out.limbs.retain(|(role, _)| *role != both);
                    out.limbs.extend([(above, upper), (below, lower)]);
                }
            }
        }
        out.spine.sort_by_key(|&b| depth(b));
        out.neck.sort_by_key(|&b| depth(b));
        out
    }

    pub fn limb(&self, role: Role) -> Option<usize> {
        self.limbs.iter().find(|(r, _)| *r == role).map(|(_, b)| *b)
    }

    pub fn is_usable(&self) -> bool {
        self.hips.is_some()
            && self.limb(Role::UpperArm(Side::Left)).is_some()
            && self.limb(Role::UpperArm(Side::Right)).is_some()
            && self.limb(Role::UpperLeg(Side::Left)).is_some()
            && self.limb(Role::UpperLeg(Side::Right)).is_some()
    }
}

/// The (source bone, target bone) pairs.
pub fn pair_bones(source: &Humanoid, target: &Humanoid) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    if let (Some(s), Some(t)) = (source.hips, target.hips) {
        pairs.push((s, t));
    }
    for (s_chain, t_chain) in [(&source.spine, &target.spine), (&source.neck, &target.neck)] {
        if s_chain.is_empty() {
            continue;
        }
        for (j, &t) in t_chain.iter().enumerate() {
            let k = if t_chain.len() == 1 { s_chain.len() - 1 } else { (j * (s_chain.len() - 1) + (t_chain.len() - 1) / 2) / (t_chain.len() - 1) };
            pairs.push((s_chain[k.min(s_chain.len() - 1)], t));
        }
    }
    if let (Some(s), Some(t)) = (source.head, target.head) {
        pairs.push((s, t));
    }
    for (role, t) in &target.limbs {
        if let Some(s) = source.limb(*role) {
            pairs.push((s, *t));
        }
    }
    pairs
}

/// Axes of the body in the rest pose: (front, right, up), as columns.
fn body_basis(skeleton: &Skeleton, human: &Humanoid, globals: &[Transform]) -> Option<Mat3> {
    let pos = |b: usize| globals[b].translation;
    let hips = pos(human.hips?);
    let top = human.head.or(human.neck.last().copied()).or(human.spine.last().copied())?;
    let up = (pos(top) - hips).normalize_or_zero();
    let right = match (human.limb(Role::UpperLeg(Side::Left)), human.limb(Role::UpperLeg(Side::Right))) {
        (Some(l), Some(r)) => pos(r) - pos(l),
        _ => pos(human.limb(Role::UpperArm(Side::Right))?) - pos(human.limb(Role::UpperArm(Side::Left))?),
    };
    let _ = skeleton;
    let front = right.cross(up).normalize_or_zero();
    let right = up.cross(front).normalize_or_zero();
    (up != Vec3::ZERO && front != Vec3::ZERO).then(|| Mat3::from_cols(front, right, up))
}

/// The body axes of who stands: up is that of the world. The back of a model leans a little,
/// each one by its own angle: taken as up it would lift who walks away from the origin, and
/// tilt who turns.
fn standing(body: Mat3) -> Mat3 {
    let front = body.x_axis.with_z(0.0).normalize_or_zero();
    // A model that lies down at rest keeps its own.
    if body.z_axis.z < 0.7 || front == Vec3::ZERO {
        return body;
    }
    Mat3::from_cols(front, Vec3::Z.cross(front), Vec3::Z)
}

/// The first child with a role, for the direction of a bone.
fn role_child(skeleton: &Skeleton, children: &[Vec<usize>], human: &Humanoid, bone: usize) -> Option<usize> {
    let mapped = |b: usize| {
        human.hips == Some(b) || human.head == Some(b) || human.spine.contains(&b) || human.neck.contains(&b) || human.limbs.iter().any(|(_, x)| *x == b)
    };
    let mut stack: Vec<usize> = children[bone].clone();
    while let Some(c) = stack.pop() {
        if mapped(c) {
            return Some(c);
        }
        stack.extend(children[c].iter().copied());
    }
    let _ = skeleton;
    None
}

pub struct Retargeter {
    pairs: Vec<(usize, usize)>,
    /// For each pair: rest correction (A⁻¹) of the target bone.
    fix: Vec<Quat>,
    align: Quat,
    source_rest: Vec<Transform>,
    target_rest: Vec<Transform>,
    scale: f32,
    source_hips: usize,
    target_hips: usize,
    /// The target's root bone (root motion), if it is above the pelvis.
    target_root: Option<usize>,
    /// Ahead and right of the target, at rest.
    front: Vec3,
    right: Vec3,
}

/// Whether the turning of the body goes to the root, as its movement does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turning {
    /// It stays in the pelvis: a clip that plays in place turns on itself.
    Pelvis,
    /// Root motion: the character turns with it.
    Root {
        /// The clip starts again from its end: the first turn follows the last.
        looping: bool,
    },
}

/// How much the turning of the pelvis is smoothed to be that of the character: its sway at
/// every step is not a turn. Seconds.
const TURN_SMOOTHING: f32 = 0.2;

/// Smooths angles without jumps, from a frame to the next.
fn smooth_turns(turns: &[f32], fps: f32, looping: bool) -> Vec<f32> {
    let (count, sigma) = (turns.len() as i64, TURN_SMOOTHING * fps);
    let radius = (3.0 * sigma).ceil() as i64;
    if count < 2 || radius < 1 {
        return turns.to_vec();
    }
    let weights: Vec<f32> = (-radius..=radius).map(|k| (-(k as f32 / sigma).powi(2) / 2.0).exp()).collect();
    let sum: f32 = weights.iter().sum();
    // The last frame of a loop is the first one of the next time around.
    let (period, whole) = (count - 1, turns[turns.len() - 1] - turns[0]);
    let at = |frame: i64| match looping {
        true => turns[frame.rem_euclid(period) as usize] + whole * frame.div_euclid(period) as f32,
        false => turns[frame.clamp(0, count - 1) as usize],
    };
    (0..count).map(|frame| weights.iter().zip(-radius..).map(|(weight, k)| weight * at(frame + k)).sum::<f32>() / sum).collect()
}

impl Retargeter {
    pub fn new(source: &Skeleton, target: &Skeleton, target_root: Option<usize>) -> Result<Self, String> {
        let hs = Humanoid::detect(source);
        let ht = Humanoid::detect(target);
        if !hs.is_usable() {
            return Err("retarget: the source skeleton is not recognized as humanoid".to_owned());
        }
        if !ht.is_usable() {
            return Err("retarget: the model skeleton is not recognized as humanoid".to_owned());
        }
        let source_rest = source.rest_globals();
        let target_rest = target.rest_globals();
        let bs = standing(body_basis(source, &hs, &source_rest).ok_or("retarget: cannot find the body axes of the source")?);
        let bt = standing(body_basis(target, &ht, &target_rest).ok_or("retarget: cannot find the body axes of the model")?);
        let align = Quat::from_mat3(&(bt * bs.transpose())).normalize();
        let pairs = pair_bones(&hs, &ht);
        let source_children = source.children();
        let target_children = target.children();
        let fix = pairs
            .iter()
            .map(|&(s, t)| {
                // Only for limbs: the spine has directions already in agreement and the
                // proportionally paired chains would falsify the correction.
                let limb = ht.limbs.iter().any(|(_, b)| *b == t);
                if !limb {
                    return Quat::IDENTITY;
                }
                let (Some(sc), Some(tc)) = (role_child(source, &source_children, &hs, s), role_child(target, &target_children, &ht, t)) else {
                    return Quat::IDENTITY;
                };
                let ds = align * (source_rest[sc].translation - source_rest[s].translation);
                let dt = target_rest[tc].translation - target_rest[t].translation;
                if ds.length_squared() < 1e-10 || dt.length_squared() < 1e-10 {
                    return Quat::IDENTITY;
                }
                // A takes the (aligned) source direction onto the target one.
                Quat::from_rotation_arc(ds.normalize(), dt.normalize()).inverse()
            })
            .collect();
        let (source_hips, target_hips) = (hs.hips.unwrap(), ht.hips.unwrap());
        let height = |rest: &[Transform], hips: usize, feet: [Option<usize>; 2]| {
            let ground = feet.iter().flatten().map(|&f| rest[f].translation).fold(None, |m: Option<f32>, p| Some(m.map_or(p.z, |m| m.min(p.z))));
            rest[hips].translation.z - ground.unwrap_or(0.0)
        };
        // Pelvis height above the feet, measured along each one's "up" axis.
        let hs_h = {
            let up = bs.z_axis;
            let hips = source_rest[source_hips].translation.dot(up);
            let feet = [hs.limb(Role::Foot(Side::Left)), hs.limb(Role::Foot(Side::Right))];
            let ground = feet.iter().flatten().map(|&f| source_rest[f].translation.dot(up)).fold(f32::MAX, f32::min);
            if ground == f32::MAX { height(&source_rest, source_hips, [None, None]) } else { hips - ground }
        };
        let ht_h = {
            let up = bt.z_axis;
            let hips = target_rest[target_hips].translation.dot(up);
            let feet = [ht.limb(Role::Foot(Side::Left)), ht.limb(Role::Foot(Side::Right))];
            let ground = feet.iter().flatten().map(|&f| target_rest[f].translation.dot(up)).fold(f32::MAX, f32::min);
            if ground == f32::MAX { height(&target_rest, target_hips, [None, None]) } else { hips - ground }
        };
        let scale = if hs_h.abs() > 1e-5 { (ht_h / hs_h).abs() } else { 1.0 };
        let target_root = target_root.filter(|&r| r != target_hips && target.is_under(target_hips, r));
        Ok(Self { pairs, fix, align, source_rest, target_rest, scale, source_hips, target_hips, target_root, front: bt.x_axis, right: bt.y_axis })
    }

    /// Height of the pelvis of the target over that of the source.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn pairs(&self) -> &[(usize, usize)] {
        &self.pairs
    }

    /// Where the body looks at each frame: radians from the rest pose, without jumps.
    fn turns(&self, source: &Skeleton, clip: &RawClip, looping: bool) -> Vec<f32> {
        let mut turns: Vec<f32> = Vec::with_capacity(clip.frames);
        for frame in 0..clip.frames {
            let mut rotation = Quat::IDENTITY;
            let mut bone = Some(self.source_hips);
            while let Some(b) = bone {
                rotation = clip.local(b, source.bones[b].rest, frame).rotation * rotation;
                bone = source.bones[b].parent;
            }
            let turn = self.align * rotation * self.source_rest[self.source_hips].rotation.inverse() * self.align.inverse();
            // From its right side, which stays level when the body bends; and from its front
            // when it is the side that points up.
            let (front, right) = ((turn * self.front).truncate(), (turn * self.right).truncate());
            let tilt = 1.0 - right.length().min(1.0);
            let looks = Vec2::new(right.y, -right.x) + front * tilt * tilt;
            let rest = self.front.truncate();
            let angle = if looks.length() < 1e-3 { turns.last().copied().unwrap_or(0.0) } else { rest.angle_to(looks) };
            let last = turns.last().copied().unwrap_or(angle);
            let step = (angle - last + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI;
            turns.push(last + step);
        }
        smooth_turns(&turns, (clip.frames - 1) as f32 / clip.duration.max(1e-4), looping)
    }

    /// Converts `clip` (of the source skeleton) into a clip of the target.
    pub fn retarget(&self, source: &Skeleton, target: &Skeleton, clip: &RawClip, turning: Turning) -> RawClip {
        let turns = match (turning, self.target_root) {
            (Turning::Root { looping }, Some(_)) => self.turns(source, clip, looping),
            _ => Vec::new(),
        };
        let mut out = RawClip { duration: clip.duration, frames: clip.frames, tracks: vec![default(); target.bones.len()] };
        let mut pair_of = vec![None; target.bones.len()];
        for (k, &(s, t)) in self.pairs.iter().enumerate() {
            pair_of[t] = Some((k, s));
        }
        let mut sg: Vec<Transform> = Vec::with_capacity(source.bones.len());
        let mut tg: Vec<Transform> = Vec::with_capacity(target.bones.len());
        for frame in 0..clip.frames {
            // Global poses of the source.
            sg.clear();
            for (i, bone) in source.bones.iter().enumerate() {
                let local = clip.local(i, bone.rest, frame);
                sg.push(bone.parent.map_or(local, |p| sg[p].mul_transform(local)));
            }
            let step = sg[self.source_hips].translation - self.source_rest[self.source_hips].translation;
            let hips_rest = self.target_rest[self.target_hips].translation;
            let hips = hips_rest + self.align * step * self.scale;
            // Global poses of the target, from the root downwards.
            tg.clear();
            for (i, bone) in target.bones.iter().enumerate() {
                let parent = bone.parent.map(|p| tg[p]).unwrap_or(Transform::IDENTITY);
                let mut local = bone.rest;
                if let Some((k, s)) = pair_of[i] {
                    let delta = sg[s].rotation * self.source_rest[s].rotation.inverse();
                    let global = (self.align * delta * self.align.inverse() * self.fix[k] * self.target_rest[i].rotation).normalize();
                    local.rotation = (parent.rotation.inverse() * global).normalize();
                    out.tracks[i].rotation.push(local.rotation);
                }
                let place = if Some(i) == self.target_root {
                    // The horizontal part of the movement of the pelvis goes here, and its turning:
                    // the pelvis stays over it as it is at rest.
                    let turn = Quat::from_rotation_z(turns.get(frame).copied().unwrap_or(0.0));
                    if !turns.is_empty() {
                        local.rotation = (parent.rotation.inverse() * turn * self.target_rest[i].rotation).normalize();
                        out.tracks[i].rotation.push(local.rotation);
                    }
                    let at = self.target_rest[i].translation;
                    let above = (hips_rest - at).with_z(0.0);
                    Some((hips - turn * above).with_z(at.z))
                } else {
                    (i == self.target_hips).then_some(hips)
                };
                if let Some(world) = place {
                    local.translation = parent.compute_affine().inverse().transform_point3(world);
                    out.tracks[i].translation.push(local.translation);
                }
                tg.push(parent.mul_transform(local));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_from_names() {
        assert_eq!(role_of("pelvis"), Some(Role::Hips));
        assert_eq!(role_of("mixamorig:Hips"), Some(Role::Hips));
        assert_eq!(role_of("spine_03"), Some(Role::Spine));
        assert_eq!(role_of("Head"), Some(Role::Head));
        assert_eq!(role_of("upperarm_l"), Some(Role::UpperArm(Side::Left)));
        assert_eq!(role_of("mixamorig:LeftArm"), Some(Role::UpperArm(Side::Left)));
        assert_eq!(role_of("mixamorig:RightForeArm"), Some(Role::LowerArm(Side::Right)));
        assert_eq!(role_of("calf_r"), Some(Role::LowerLeg(Side::Right)));
        assert_eq!(role_of("mixamorig:LeftUpLeg"), Some(Role::UpperLeg(Side::Left)));
        assert_eq!(role_of("mixamorig:LeftLeg"), Some(Role::LowerLeg(Side::Left)));
        assert_eq!(role_of("ball_l"), Some(Role::Toes(Side::Left)));
        assert_eq!(role_of("thigh.L"), Some(Role::UpperLeg(Side::Left)));
        assert_eq!(role_of("lowerarm_twist_01_l"), None);
        assert_eq!(role_of("index_01_l"), None);
        assert_eq!(role_of("ik_foot_root"), None);
    }

    #[test]
    fn the_leg_above_a_shin_is_the_thigh() {
        let mut list = vec![("Hips".to_owned(), None, Transform::default())];
        for side in ["Left", "Right"] {
            let hips = 0;
            for (bone, parent) in [("Leg", None), ("Shin", Some(0)), ("Foot", Some(1))] {
                let above = parent.map_or(hips, |_| list.len() - 1);
                list.push((format!("{side}{bone}"), Some(above), Transform::default()));
            }
        }
        let skeleton = Skeleton::from_bones(list);
        let humanoid = Humanoid::detect(&skeleton);
        let name = |role| humanoid.limb(role).map(|bone| skeleton.bones[bone].name.as_str());
        assert_eq!(name(Role::UpperLeg(Side::Left)), Some("LeftLeg"));
        assert_eq!(name(Role::LowerLeg(Side::Left)), Some("LeftShin"));
        assert_eq!(name(Role::UpperLeg(Side::Right)), Some("RightLeg"));
        assert_eq!(name(Role::Foot(Side::Right)), Some("RightFoot"));
    }

    #[test]
    fn the_names_of_motion_capture_are_known() {
        let mut list = vec![("Hips".to_owned(), None, Transform::default())];
        for side in ["Left", "Right"] {
            for chain in [["Collar", "Shoulder", "Elbow", "Wrist"], ["Hip", "Knee", "Ankle", "Toe"]] {
                for (step, bone) in chain.iter().enumerate() {
                    let above = if step == 0 { 0 } else { list.len() - 1 };
                    list.push((format!("{side}{bone}"), Some(above), Transform::default()));
                }
            }
        }
        let skeleton = Skeleton::from_bones(list);
        let humanoid = Humanoid::detect(&skeleton);
        let name = |role| humanoid.limb(role).map(|bone| skeleton.bones[bone].name.as_str());
        for (role, bone) in [
            (Role::Shoulder(Side::Left), "LeftCollar"),
            (Role::UpperArm(Side::Left), "LeftShoulder"),
            (Role::Hand(Side::Right), "RightWrist"),
            (Role::UpperLeg(Side::Right), "RightHip"),
            (Role::LowerLeg(Side::Right), "RightKnee"),
        ] {
            assert_eq!(name(role), Some(bone));
        }
        assert!(humanoid.is_usable());
    }

    /// Minimal skeleton: pelvis, spine, head, arms and legs. `arm_down`
    /// lowers the rest arms (A-pose).
    fn rig(prefix: &str, spine: usize, scale: f32, arm_down: f32) -> Skeleton {
        let mut list: Vec<(String, Option<usize>, Transform)> = Vec::new();
        let mut add = |name: String, parent: Option<usize>, t: Vec3, r: Quat| {
            list.push((name, parent, Transform::from_translation(t * scale).with_rotation(r)));
            list.len() - 1
        };
        let root = add(format!("{prefix}root"), None, Vec3::ZERO, Quat::IDENTITY);
        let hips = add("pelvis".into(), Some(root), Vec3::new(0.0, 0.0, 1.0), Quat::IDENTITY);
        let mut top = hips;
        for i in 0..spine {
            top = add(format!("spine_0{}", i + 1), Some(top), Vec3::new(0.0, 0.0, 0.5 / spine as f32), Quat::IDENTITY);
        }
        add("head".into(), Some(top), Vec3::new(0.0, 0.0, 0.2), Quat::IDENTITY);
        for (side, y) in [("l", -1.0f32), ("r", 1.0)] {
            let dir = Vec3::new(0.0, y * arm_down.cos(), -arm_down.sin());
            let up = add(format!("upperarm_{side}"), Some(top), Vec3::new(0.0, 0.2 * y, 0.0), Quat::IDENTITY);
            let low = add(format!("lowerarm_{side}"), Some(up), dir * 0.3, Quat::IDENTITY);
            add(format!("hand_{side}"), Some(low), dir * 0.3, Quat::IDENTITY);
            let thigh = add(format!("thigh_{side}"), Some(hips), Vec3::new(0.0, 0.1 * y, 0.0), Quat::IDENTITY);
            let calf = add(format!("calf_{side}"), Some(thigh), Vec3::new(0.0, 0.0, -0.45), Quat::IDENTITY);
            add(format!("foot_{side}"), Some(calf), Vec3::new(0.0, 0.0, -0.45), Quat::IDENTITY);
        }
        Skeleton::from_bones(list)
    }

    #[test]
    fn raised_arm_stays_raised() {
        // Source in A-pose (arms down by 45°), larger, 4 vertebrae;
        // target in T-pose with 2 vertebrae.
        let source = rig("s_", 4, 1.5, std::f32::consts::FRAC_PI_4);
        let target = rig("t_", 2, 1.0, 0.0);
        // The source lifts the left arm (towards -Y) until it is vertical: 135°
        // around X, from 45° below the horizon.
        let mut clip = RawClip::new(1.0, source.bones.len());
        let lift = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_4 * 3.0);
        clip.tracks[source.index("upperarm_l").unwrap()].rotation = vec![lift; clip.frames];
        let times: Vec<f32> = (0..clip.frames).map(|i| clip.time_of(i)).collect();
        clip.tracks[source.index("pelvis").unwrap()].translation = times.iter().map(|t| Vec3::new(3.0 * t, 0.0, 1.5)).collect();
        let r = Retargeter::new(&source, &target, target.index("t_root")).unwrap();
        let out = r.retarget(&source, &target, &clip, Turning::Pelvis);
        // Target pose at t = 0.5.
        let mut g: Vec<Transform> = Vec::new();
        for (i, bone) in target.bones.iter().enumerate() {
            let local = out.local(i, bone.rest, 30);
            g.push(match bone.parent {
                Some(p) => g[p].mul_transform(local),
                None => local,
            });
        }
        let up = target.index("upperarm_l").unwrap();
        let low = target.index("lowerarm_l").unwrap();
        let dir = (g[low].translation - g[up].translation).normalize();
        assert!(dir.dot(Vec3::Z) > 0.99, "the arm must point up: {dir}");
        // Pelvis: 3 m forward in the source (1.5 tall) = 2 m in the target,
        // moved onto the root; 1 m halfway through the clip.
        let root = target.index("t_root").unwrap();
        let hips_t = target.index("pelvis").unwrap();
        assert!((g[root].translation.x - 1.0).abs() < 1e-3, "{}", g[root].translation);
        assert!((g[hips_t].translation - Vec3::new(1.0, 0.0, 1.0)).length() < 1e-3, "{}", g[hips_t].translation);
    }

    #[test]
    fn a_turn_goes_to_the_root() {
        let (source, target) = (rig("s_", 4, 1.5, 0.3), rig("t_", 2, 1.0, 0.0));
        // A turn to the right by 90° a second, with the sway of the steps on top, around a circle.
        let mut clip = RawClip::new(2.0, source.bones.len());
        let times: Vec<f32> = (0..clip.frames).map(|i| clip.time_of(i)).collect();
        let turn = |t: f32| t * std::f32::consts::FRAC_PI_2;
        let pelvis = &mut clip.tracks[source.index("pelvis").unwrap()];
        pelvis.rotation = times.iter().map(|t| Quat::from_rotation_z(turn(*t) + 0.1 * (t * 12.0).sin()) * Quat::from_rotation_y(0.3)).collect();
        pelvis.translation = times.iter().map(|t| Vec3::new(turn(*t).sin(), 1.0 - turn(*t).cos(), 1.5)).collect();
        let r = Retargeter::new(&source, &target, target.index("t_root")).unwrap();
        let (root, foot) = (target.index("t_root").unwrap(), target.index("foot_r").unwrap());
        let global = |clip: &RawClip, bone: usize, frame: usize| {
            let mut out = clip.local(bone, target.bones[bone].rest, frame);
            let mut above = target.bones[bone].parent;
            while let Some(p) = above {
                out = clip.local(p, target.bones[p].rest, frame).mul_transform(out);
                above = target.bones[p].parent;
            }
            out
        };
        let still = r.retarget(&source, &target, &clip, Turning::Pelvis);
        let moved = r.retarget(&source, &target, &clip, Turning::Root { looping: false });
        for frame in [0, 40, 80, 120] {
            // The pose in the world is the same: only who carries the turn changes.
            let (a, b) = (global(&still, foot, frame), global(&moved, foot, frame));
            assert!(a.translation.distance(b.translation) < 1e-3 && a.rotation.angle_between(b.rotation) < 1e-3, "{frame}: {a:?} {b:?}");
        }
        let yaw = |frame: usize| crate::curves::yaw_of(moved.tracks[root].rotation[frame]);
        assert!(still.tracks[root].rotation.is_empty());
        assert!((yaw(60) - turn(1.0)).abs() < 0.05, "without the sway: {}", yaw(60));
        // A loop turns at the same speed over its end.
        let looped = r.turns(&source, &clip, true);
        let step = |a: f32, b: f32| (b - a) * 60.0;
        assert!((step(looped[0], looped[1]) - step(looped[119], looped[120])).abs() < 0.1);
    }

    #[test]
    fn who_walks_away_stays_on_the_ground() {
        // The back of the source leans at rest, as that of a real model does.
        let mut source = rig("s_", 4, 1.0, 0.3);
        let spine = source.index("spine_01").unwrap();
        source.bones[spine].rest.rotation = Quat::from_rotation_y(0.15);
        let target = rig("t_", 2, 1.0, 0.0);
        let mut clip = RawClip::new(1.0, source.bones.len());
        let pelvis = source.index("pelvis").unwrap();
        clip.tracks[pelvis].translation = (0..clip.frames).map(|i| Vec3::new(5.0 * clip.time_of(i), 2.0, 1.0)).collect();
        clip.tracks[pelvis].rotation = vec![Quat::from_rotation_z(1.5); clip.frames];
        let r = Retargeter::new(&source, &target, target.index("t_root")).unwrap();
        let out = r.retarget(&source, &target, &clip, Turning::Root { looping: false });
        let hips = target.index("pelvis").unwrap();
        for frame in [0, 60] {
            let place = out.local(hips, target.bones[hips].rest, frame);
            assert!((place.translation.z - 1.0).abs() < 1e-4, "{frame}: {place:?}");
            assert!((place.rotation * Vec3::Z).distance(Vec3::Z) < 1e-4, "it stands straight: {place:?}");
        }
    }
}
