//! The nodes that correct a pose for where the character is in the world:
//! two-bone IK, look-at, feet on the ground. They work on the pose, before it is
//! written on the bones, in the order of the graph.
//!
//! **Feet.** The animation is made on a flat floor, the plane of the model's
//! origin. For each foot a vertical ray is cast at the animated foot's position
//! and it measures how far the real ground is above or below that plane: the foot
//! moves by that amount, and keeps its height from the ground. So a foot lifted in
//! a step stays lifted (no need to detect when a foot is planted) and on a plane
//! nothing changes. The pelvis drops by the height difference of the lowest foot,
//! up to `max_pelvis_drop`: on a step the lower leg reaches the ground without
//! stretching. The foot turns towards the ground normal, within `max_foot_angle`.
//! Everything is damped over time, and in the air the weight goes to zero.

use crate::skeleton::Skeleton;
use bevy::prelude::*;
use oxide_axes::{FORWARD, UP};
use oxide_protocol::animation::TipRotation;

/// What a character has around it, for the nodes that need it.
pub struct Surroundings<'a> {
    /// From the space of the model (the parent of its first bone) to the world.
    pub model: Transform,
    /// The entity with the `Animator`, in the world.
    pub body: Transform,
    /// The character is in the air: no ground for the feet.
    pub airborne: bool,
    /// How far a floor that moves took the character in this frame.
    pub carried: Vec3,
    /// How far the clips that move the legs go in this frame, by themselves.
    pub going: Vec3,
    /// Values of the `Target` parameters, aligned with the parameters.
    pub targets: &'a [Option<Transform>],
    /// The ground below a point, at most this far, on these layers.
    pub ground: &'a (dyn Fn(Vec3, f32, Option<u32>) -> Option<Ground> + Sync),
}

impl Surroundings<'_> {
    /// A character in the origin with nothing around.
    pub const NOTHING: Surroundings<'static> =
        Surroundings { model: Transform::IDENTITY, body: Transform::IDENTITY, airborne: true, carried: Vec3::ZERO, going: Vec3::ZERO, targets: &[], ground: &|_, _, _| None };

    fn target(&self, index: usize) -> Option<Transform> {
        self.targets.get(index).copied().flatten()
    }
}

/// The ground under a foot: contact height and normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ground {
    pub height: f32,
    pub normal: Vec3,
}

/// A pose in the world: reads and turns single bones.
struct Posed<'a> {
    skeleton: &'a Skeleton,
    bones: &'a mut [Transform],
    model: Transform,
}

impl Posed<'_> {
    fn parent(&self, bone: usize) -> Transform {
        self.skeleton.bones[bone].parent.map_or(self.model, |p| self.world(p))
    }

    fn world(&self, bone: usize) -> Transform {
        self.parent(bone).mul_transform(self.bones[bone])
    }

    /// Turns the three bones of a chain so that its end reaches `target`; `tip`:
    /// the rotation of the last bone in the world, or with the chain.
    fn solve(&mut self, [a, b, c]: [usize; 3], target: Vec3, pole: Vec3, tip: impl FnOnce(Transform, Quat) -> Quat) {
        let parent = self.parent(a);
        let ga = parent.mul_transform(self.bones[a]);
        let gb = ga.mul_transform(self.bones[b]);
        let gc = gb.mul_transform(self.bones[c]);
        let (r_root, r_mid) = solve_two_bone(ga.translation, gb.translation, gc.translation, target, pole);
        let new_a = r_root * ga.rotation;
        let new_b = r_mid * r_root * gb.rotation;
        let new_c = tip(gc, r_mid * r_root * gc.rotation);
        self.bones[a].rotation = (parent.rotation.inverse() * new_a).normalize();
        self.bones[b].rotation = (new_a.inverse() * new_b).normalize();
        self.bones[c].rotation = (new_b.inverse() * new_c).normalize();
    }
}

/// Analytic solution: the rotations in the world to add to the first and middle
/// bone so that the end reaches `target` (or as close as possible),
/// with the knee/elbow towards `pole`.
pub fn solve_two_bone(a: Vec3, b: Vec3, c: Vec3, target: Vec3, pole: Vec3) -> (Quat, Quat) {
    let l1 = (b - a).length();
    let l2 = (c - b).length();
    if l1 < 1e-6 || l2 < 1e-6 {
        return (Quat::IDENTITY, Quat::IDENTITY);
    }
    let to_target = target - a;
    let dist = to_target.length().clamp((l1 - l2).abs() + 1e-4, l1 + l2 - 1e-4);
    let dir = to_target.normalize_or(c - a);
    // Bending plane: first bone, target and pole.
    let mut bend = (pole - a) - dir * (pole - a).dot(dir);
    if bend.length_squared() < 1e-10 {
        bend = (b - a) - dir * (b - a).dot(dir);
    }
    let bend = bend.normalize_or(dir.any_orthonormal_vector());
    // Law of cosines: angle at the root between the target direction and the first bone.
    let cos_a = ((l1 * l1 + dist * dist - l2 * l2) / (2.0 * l1 * dist)).clamp(-1.0, 1.0);
    let sin_a = (1.0 - cos_a * cos_a).sqrt();
    let new_b = a + (dir * cos_a + bend * sin_a) * l1;
    let new_c = a + dir * dist;
    let r_root = Quat::from_rotation_arc((b - a).normalize(), (new_b - a).normalize());
    // After the root, the end is here; the middle bone brings it to the target.
    let c1 = a + r_root * (c - a);
    let r_mid = Quat::from_rotation_arc((c1 - new_b).normalize(), (new_c - new_b).normalize());
    (r_root, r_mid)
}

/// The part of the way to go in `dt` for something that follows in `smoothing` seconds.
fn follow(dt: f32, smoothing: f32) -> f32 {
    if smoothing > 0.0 { (dt / smoothing).min(1.0) } else { 1.0 }
}

// ---------------------------------------------------------------------------
// Two-bone IK

#[derive(Clone, Copy, Debug)]
pub enum TargetRt {
    Param(usize),
    Bone { bone: usize, offset: Vec3 },
}

#[derive(Clone, Debug)]
pub struct TwoBoneIkRt {
    pub chain: [usize; 3],
    pub target: TargetRt,
    pub pole: Vec3,
    pub tip_rotation: TipRotation,
    pub fade: f32,
}

#[derive(Clone, Debug, Default)]
pub struct TwoBoneIkState {
    weight: f32,
    /// The last target: the chain leaves it slowly when it goes away.
    last: Option<Transform>,
}

impl TwoBoneIkRt {
    pub fn apply(&self, state: &mut TwoBoneIkState, weight: f32, skeleton: &Skeleton, bones: &mut [Transform], around: &Surroundings, dt: f32) {
        let mut posed = Posed { skeleton, bones, model: around.model };
        let target = match self.target {
            TargetRt::Param(index) => around.target(index),
            TargetRt::Bone { bone, offset } => Some(posed.world(bone).mul_transform(Transform::from_translation(offset))),
        };
        let wanted = if target.is_some() { weight } else { 0.0 };
        let step = if self.fade > 0.0 { dt / self.fade } else { 1.0 };
        state.weight += (wanted - state.weight).clamp(-step, step);
        state.last = target.or(state.last);
        let (Some(target), true) = (state.last, state.weight > 1e-3) else { return };
        let w = state.weight;
        let first = posed.world(self.chain[0]).translation;
        let end = posed.world(self.chain[2]).translation;
        let pole = first + around.body.rotation * self.pole;
        posed.solve(self.chain, end.lerp(target.translation, w), pole, |animated, with_chain| match self.tip_rotation {
            TipRotation::Follow => with_chain,
            TipRotation::Keep => with_chain.slerp(animated.rotation, w),
            TipRotation::Target => with_chain.slerp(target.rotation, w),
        });
    }
}

// ---------------------------------------------------------------------------
// Look-at

#[derive(Clone, Debug)]
pub struct LookAtRt {
    pub target: usize,
    pub offset: Vec3,
    pub bones: Vec<(usize, f32)>,
    /// Radians.
    pub max_angle: f32,
    pub forward: Vec3,
    pub smoothing: f32,
}

#[derive(Clone, Debug, Default)]
pub struct LookAtState {
    weight: f32,
    point: Option<Vec3>,
}

impl LookAtRt {
    pub fn apply(&self, state: &mut LookAtState, weight: f32, skeleton: &Skeleton, bones: &mut [Transform], around: &Surroundings, dt: f32) {
        let goal = around.target(self.target).map(|t| t.translation + self.offset);
        let k = follow(dt, self.smoothing);
        let wanted = if goal.is_some() { weight } else { 0.0 };
        state.weight += (wanted - state.weight) * k;
        if state.weight <= 1e-3 {
            // The next target is looked at from the pose, not from the old one.
            state.point = None;
            return;
        }
        let point = match (state.point, goal) {
            (Some(point), Some(goal)) => point.lerp(goal, k),
            (point, goal) => goal.or(point).unwrap_or_default(),
        };
        state.point = Some(point);
        let posed = Posed { skeleton, bones, model: around.model };
        let Some(&(head, _)) = self.bones.last() else { return };
        let forward = (around.body.rotation * self.forward).normalize_or(FORWARD);
        let wanted = (point - posed.world(head).translation).normalize_or(forward);
        // No farther than this from the front of the body.
        let angle = forward.angle_between(wanted);
        let wanted = if angle > self.max_angle { forward.slerp(wanted, self.max_angle / angle) } else { wanted };
        let total = Quat::IDENTITY.slerp(Quat::from_rotation_arc(forward, wanted), state.weight);
        // Each bone turns by its part in the world, on top of what its parents did.
        for &(bone, share) in &self.bones {
            let parent = posed.parent(bone).rotation;
            let world = parent * posed.bones[bone].rotation;
            let turned = Quat::IDENTITY.slerp(total, share.clamp(0.0, 1.0)) * world;
            posed.bones[bone].rotation = (parent.inverse() * turned).normalize();
        }
    }
}

// ---------------------------------------------------------------------------
// Feet on the ground

#[derive(Clone, Debug)]
pub struct FootIkRt {
    pub pelvis: Option<usize>,
    /// Thigh, calf, foot.
    pub legs: Vec<[usize; 3]>,
    pub ray_above: f32,
    pub ray_below: f32,
    pub max_pelvis_drop: f32,
    pub max_foot_raise: f32,
    pub max_foot_angle: f32,
    pub forward: Vec3,
    pub smoothing: f32,
    pub ground_layers: Option<u32>,
    /// How far from the pose a foot that stands still is held.
    pub hold: f32,
    /// For each leg, its place among [`crate::graph::Program::standing`].
    pub standing: Vec<Option<usize>>,
}

/// A foot that is held where it stood.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Held {
    on: bool,
    /// From where the pose has it, on the ground.
    offset: Vec2,
    /// Where the pose had it at the last frame.
    last: Option<Vec2>,
}

/// Seconds for half of the way back to the pose.
const LET_GO: f32 = 0.06;
/// A foot does not go this far in a frame: the character was put somewhere else (metres).
const ELSEWHERE: f32 = 0.5;

impl Held {
    /// `place`: where the pose has the foot now. `carried`: how far the floor went under it.
    /// `stands`: how much of what plays has it still. Gives how far from the pose it is.
    fn follow(&mut self, place: Vec2, carried: Vec2, stands: f32, most: f32, dt: f32) -> Vec2 {
        let moved = self.last.map_or(Vec2::ZERO, |last| place - last - carried);
        self.last = Some(place);
        if moved.length() > ELSEWHERE {
            (self.on, self.offset) = (false, Vec2::ZERO);
            return Vec2::ZERO;
        }
        if !self.on {
            // Not again before it is back, or it would never come back.
            self.on = stands > 0.6 && self.offset.length() < 0.02;
        } else if stands < 0.4 {
            self.on = false;
        }
        if self.on {
            self.offset -= moved;
            self.on = self.offset.length() <= most;
            self.offset = self.offset.clamp_length_max(most);
        }
        if !self.on {
            self.offset *= (-std::f32::consts::LN_2 * dt / LET_GO).exp();
        }
        self.offset
    }
}

/// Values damped between one frame and the next.
#[derive(Clone, Debug, Default)]
pub struct FootIkState {
    weight: f32,
    /// Movement of the pelvis along Z (metres, ≤ 0).
    pelvis: f32,
    /// Per leg: ground height difference and normal.
    feet: Vec<(f32, Vec3)>,
    held: Vec<Held>,
    /// Where the character was.
    body: Option<Vec2>,
    /// How differently from its clips it goes: metres per second.
    astray: Vec2,
}

/// How much a character goes as its clips do, from 0 to 1. A foot that stands still in the
/// clip stands still in the world only then: not when it walks on the spot, or when
/// something else takes it away.
fn goes_along(astray: f32, speed: f32) -> f32 {
    let little = 0.2 + 0.25 * speed;
    1.0 - ((astray - little) / (0.5 * little)).clamp(0.0, 1.0)
}

/// Seconds for most of a change in how it goes to be believed: a frame says little.
const BELIEVED: f32 = 0.05;

/// Height differences of the feet from the plane of the animation, and drop of
/// the pelvis. A foot without ground below stays as it is; no foot rises more than
/// `max_raise`. The pelvis drops by the lowest height difference (never rises: on
/// uphill steps the character controller already raises it).
pub fn plan(floor: f32, feet: &[Option<Ground>], max_drop: f32, max_raise: f32) -> (f32, Vec<f32>) {
    let deltas: Vec<f32> = feet.iter().map(|g| g.map_or(0.0, |g| (g.height - floor).clamp(-max_drop, max_raise))).collect();
    let lowest = deltas.iter().copied().fold(0.0f32, f32::min);
    (lowest.max(-max_drop), deltas)
}

/// The rotation in the world that aligns the foot to the ground normal, within
/// `max_angle` degrees.
pub fn tilt(normal: Vec3, max_angle: f32) -> Quat {
    let normal = normal.normalize_or(UP);
    if normal.z <= 0.0 {
        return Quat::IDENTITY;
    }
    let angle = UP.angle_between(normal);
    let max = max_angle.max(0.0).to_radians();
    let full = Quat::from_rotation_arc(UP, normal);
    if angle > max && angle > 1e-6 { Quat::IDENTITY.slerp(full, max / angle) } else { full }
}

/// The knee pole: on the side where the pose already bends it, so that a foot that
/// does not move leaves the leg as it is; in front as the leg gets straight, when
/// that side means little.
pub fn knee_pole(hip: Vec3, knee: Vec3, foot: Vec3, forward: Vec3) -> Vec3 {
    let length = (knee - hip).length() + (foot - knee).length();
    let bent = knee - (hip + foot) * 0.5;
    let straight = (0.02 * length - bent.length()).max(0.0);
    let toward = (bent + forward.normalize_or(FORWARD) * straight).normalize_or(forward);
    knee + toward * length
}

impl FootIkRt {
    /// `standing`: how much each foot stands still in what plays.
    #[allow(clippy::too_many_arguments)]
    pub fn apply(&self, state: &mut FootIkState, weight: f32, skeleton: &Skeleton, bones: &mut [Transform], around: &Surroundings, standing: &[f32], dt: f32) {
        let k = follow(dt, self.smoothing);
        let wanted = if around.airborne { 0.0 } else { weight };
        state.weight += (wanted - state.weight) * k;
        state.feet.resize(self.legs.len(), (0.0, UP));
        if state.weight <= 1e-3 {
            state.pelvis = 0.0;
            state.feet.iter_mut().for_each(|f| *f = (0.0, UP));
            state.held.clear();
            (state.body, state.astray) = (None, Vec2::ZERO);
            return;
        }
        let mut posed = Posed { skeleton, bones, model: around.model };
        let floor = around.model.translation.z;
        let forward = around.body.rotation * self.forward;
        let w = state.weight;
        // Feet that stand still stay where they are, and look for the ground there.
        let (here, carried, going) = (around.body.translation.truncate(), around.carried.truncate(), around.going.truncate());
        if let Some(before) = state.body.replace(here)
            && dt > 1e-4
        {
            state.astray = state.astray.lerp((here - before - carried - going) / dt, 1.0 - (-dt / BELIEVED).exp());
        }
        let along = goes_along(state.astray.length(), going.length() / dt.max(1e-4));
        state.held.resize(self.legs.len(), Held::default());
        let held: Vec<Vec3> = (self.legs.iter().enumerate())
            .map(|(i, leg)| {
                let stands = self.standing.get(i).copied().flatten().and_then(|k| standing.get(k)).copied().unwrap_or(0.0);
                let place = posed.world(leg[2]).translation.truncate();
                if self.hold > 0.0 { state.held[i].follow(place, carried, stands * along, self.hold, dt).extend(0.0) * w } else { Vec3::ZERO }
            })
            .collect();
        let grounds: Vec<Option<Ground>> = self
            .legs
            .iter()
            .zip(&held)
            .map(|(leg, held)| {
                let foot = posed.world(leg[2]).translation + held;
                let origin = foot.with_z(foot.z.max(floor) + self.ray_above);
                (around.ground)(origin, origin.z - floor + self.ray_below, self.ground_layers)
            })
            .collect();
        let (pelvis, deltas) = plan(floor, &grounds, self.max_pelvis_drop, self.max_foot_raise);
        state.pelvis += (pelvis - state.pelvis) * k;
        for ((delta, ground), (d, n)) in deltas.iter().zip(&grounds).zip(&mut state.feet) {
            *d += (delta - *d) * k;
            *n = n.lerp(ground.map_or(UP, |g| g.normal), k).normalize_or(UP);
        }
        // The pelvis goes down along Z of the world.
        let drop = UP * state.pelvis * w;
        if let Some(pelvis) = self.pelvis {
            let parent = posed.parent(pelvis);
            posed.bones[pelvis].translation += (parent.rotation.inverse() * drop) / parent.scale.max(Vec3::splat(1e-6));
        }
        // The legs: the animated foot moved by the height difference of its ground.
        for ((leg, &(delta, normal)), held) in self.legs.iter().zip(&state.feet).zip(held) {
            let [hip, knee, foot] = leg.map(|bone| posed.world(bone).translation);
            // The pelvis took the animated foot down with it.
            let target = foot - if self.pelvis.is_some() { drop } else { Vec3::ZERO } + UP * delta * w + held;
            let pole = knee_pole(hip, knee, foot, forward);
            let turn = Quat::IDENTITY.slerp(tilt(normal, self.max_foot_angle), w);
            posed.solve(*leg, target, pole, |animated, _| turn * animated.rotation);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_bones_reach_the_target() {
        let a = Vec3::new(0.0, 0.0, 1.0);
        let b = Vec3::new(0.0, 0.0, 0.55);
        let c = Vec3::new(0.0, 0.0, 0.1);
        let target = Vec3::new(0.3, 0.2, 0.3);
        let pole = Vec3::new(1.0, 0.0, 0.55);
        let (r_root, r_mid) = solve_two_bone(a, b, c, target, pole);
        let nb = a + r_root * (b - a);
        let nc = nb + r_mid * (r_root * (c - b));
        assert!((nc - target).length() < 1e-3, "{nc} != {target}");
        assert!(((nb - a).length() - 0.45).abs() < 1e-4 && ((nc - nb).length() - 0.45).abs() < 1e-4, "lengths preserved");
        assert!(nb.x > 0.0, "the knee points towards the pole: {nb}");
        // Target too far: the chain stretches towards it.
        let far = Vec3::new(5.0, 0.0, 1.0);
        let (r_root, r_mid) = solve_two_bone(a, b, c, far, pole);
        let nb = a + r_root * (b - a);
        let nc = nb + r_mid * (r_root * (c - b));
        assert!((nc - a).normalize().dot(FORWARD) > 0.999 && (nc - a).length() > 0.89, "{nc}");
    }

    /// Spine, head, and an arm along +Y: shoulder, elbow, hand.
    fn body() -> Skeleton {
        let at = Transform::from_xyz;
        Skeleton::from_bones(vec![
            ("spine".into(), None, at(0.0, 0.0, 1.0)),
            ("head".into(), Some(0), at(0.0, 0.0, 0.6)),
            ("shoulder".into(), Some(0), at(0.0, 0.2, 0.4)),
            ("elbow".into(), Some(2), at(0.0, 0.3, 0.0)),
            ("hand".into(), Some(3), at(0.0, 0.3, 0.0)),
        ])
    }

    fn world(skeleton: &Skeleton, bones: &[Transform], model: Transform, bone: usize) -> Transform {
        let mut bones = bones.to_vec();
        Posed { skeleton, bones: &mut bones, model }.world(bone)
    }

    #[test]
    fn a_hand_reaches_its_target_and_leaves_it_slowly() {
        let skeleton = body();
        let rest: Vec<Transform> = skeleton.bones.iter().map(|b| b.rest).collect();
        let model = Transform::from_xyz(5.0, 0.0, 0.0).with_rotation(Quat::from_rotation_z(1.0));
        let goal = Transform { translation: Vec3::new(5.2, 0.3, 1.3), rotation: Quat::from_rotation_x(0.5), scale: Vec3::ONE };
        let ik = TwoBoneIkRt { chain: [2, 3, 4], target: TargetRt::Param(1), pole: Vec3::NEG_X, tip_rotation: TipRotation::Target, fade: 0.2 };
        let mut state = TwoBoneIkState::default();
        let mut hand = |target: Option<Transform>, dt: f32| {
            let mut bones = rest.clone();
            let around = Surroundings { model, body: model, targets: &[None, target], ..Surroundings::NOTHING };
            ik.apply(&mut state, 1.0, &skeleton, &mut bones, &around, dt);
            world(&skeleton, &bones, model, 4)
        };
        let animated = hand(None, 0.1);
        assert!(animated.translation.distance(world(&skeleton, &rest, model, 4).translation) < 1e-5, "no target, nothing changes");
        hand(Some(goal), 0.1);
        let reached = hand(Some(goal), 0.2);
        assert!(reached.translation.distance(goal.translation) < 1e-3, "{}", reached.translation);
        assert!(reached.rotation.angle_between(goal.rotation) < 1e-3);
        // The target goes away: halfway back after half of the fade.
        let leaving = hand(None, 0.1).translation;
        assert!(leaving.distance(goal.translation) > 0.05 && leaving.distance(animated.translation) > 0.05, "{leaving}");
        assert!(hand(None, 0.1).translation.distance(animated.translation) < 1e-3);
    }

    #[test]
    fn a_hand_follows_a_bone() {
        let skeleton = body();
        let mut bones: Vec<Transform> = skeleton.bones.iter().map(|b| b.rest).collect();
        let ik = TwoBoneIkRt {
            chain: [2, 3, 4],
            target: TargetRt::Bone { bone: 1, offset: Vec3::new(0.2, 0.0, 0.0) },
            pole: Vec3::NEG_X,
            tip_rotation: TipRotation::Follow,
            fade: 0.0,
        };
        ik.apply(&mut default(), 1.0, &skeleton, &mut bones, &Surroundings::NOTHING, 0.1);
        let hand = world(&skeleton, &bones, Transform::IDENTITY, 4).translation;
        assert!(hand.distance(Vec3::new(0.2, 0.0, 1.6)) < 1e-3, "{hand}");
    }

    #[test]
    fn the_head_turns_to_the_target_within_its_limit() {
        let skeleton = body();
        let rest: Vec<Transform> = skeleton.bones.iter().map(|b| b.rest).collect();
        let look = LookAtRt { target: 0, offset: Vec3::ZERO, bones: vec![(0, 0.4), (1, 0.6)], max_angle: 60f32.to_radians(), forward: FORWARD, smoothing: 0.0 };
        let front = |target: Vec3| {
            let mut bones = rest.clone();
            let around = Surroundings { targets: &[Some(Transform::from_translation(target))], ..Surroundings::NOTHING };
            look.apply(&mut default(), 1.0, &skeleton, &mut bones, &around, 0.1);
            world(&skeleton, &bones, Transform::IDENTITY, 1).rotation * FORWARD
        };
        let half_right = front(Vec3::new(10.0, 10.0, 1.6));
        assert!((half_right.y.atan2(half_right.x).to_degrees() - 45.0).abs() < 0.5, "{half_right}");
        let behind = front(Vec3::new(-10.0, 1.0, 1.6));
        assert!((FORWARD.angle_between(behind).to_degrees() - 60.0).abs() < 0.5, "{behind}");
    }

    #[test]
    fn nothing_changes_on_a_plane() {
        let flat = Some(Ground { height: 0.0, normal: UP });
        assert_eq!(plan(0.0, &[flat, flat], 0.45, 0.5), (0.0, vec![0.0, 0.0]));
        assert_eq!(tilt(UP, 30.0), Quat::IDENTITY);
    }

    /// A leg in the middle of a step, the knee a little to the side: on a flat ground
    /// the feet node gives the pose back.
    #[test]
    fn a_leg_on_a_plane_stays_as_animated() {
        let at = Transform::from_xyz;
        let skeleton = Skeleton::from_bones(vec![
            ("pelvis".into(), None, at(0.0, 0.0, 0.9)),
            ("thigh".into(), Some(0), at(0.0, 0.1, 0.0).with_rotation(Quat::from_euler(EulerRot::XYZ, 0.12, -0.5, 0.2))),
            ("calf".into(), Some(1), at(0.0, 0.0, -0.42).with_rotation(Quat::from_rotation_y(0.7))),
            ("foot".into(), Some(2), at(0.0, 0.0, -0.42)),
        ]);
        let rest: Vec<Transform> = skeleton.bones.iter().map(|b| b.rest).collect();
        let mut bones = rest.clone();
        let feet = FootIkRt {
            pelvis: Some(0),
            legs: vec![[1, 2, 3]],
            ray_above: 0.5,
            ray_below: 0.6,
            max_pelvis_drop: 0.45,
            max_foot_raise: 0.5,
            max_foot_angle: 30.0,
            forward: FORWARD,
            smoothing: 0.0,
            ground_layers: None,
            hold: 0.1,
            standing: vec![Some(0)],
        };
        let around = Surroundings { airborne: false, ground: &|_, _, _| Some(Ground { height: 0.0, normal: UP }), ..Surroundings::NOTHING };
        feet.apply(&mut default(), 1.0, &skeleton, &mut bones, &around, &[1.0], 0.1);
        for bone in 0..4 {
            let moved = world(&skeleton, &bones, Transform::IDENTITY, bone).translation.distance(world(&skeleton, &rest, Transform::IDENTITY, bone).translation);
            assert!(moved < 1e-3, "{}: {moved}", skeleton.bones[bone].name);
        }
    }

    #[test]
    fn on_a_step_the_pelvis_drops_for_the_lower_foot() {
        // The character stands on the step (plane at 0.25), one foot is down.
        let up = Some(Ground { height: 0.25, normal: UP });
        let down = Some(Ground { height: 0.0, normal: UP });
        let (pelvis, deltas) = plan(0.25, &[up, down], 0.45, 0.5);
        assert!((pelvis + 0.25).abs() < 1e-6 && deltas[0] == 0.0 && (deltas[1] + 0.25).abs() < 1e-6);
        // Too low: the pelvis stops, the foot does not go beyond the limit.
        let (pelvis, deltas) = plan(1.0, &[up, down], 0.45, 0.5);
        assert_eq!(pelvis, -0.45);
        assert_eq!(deltas[1], -0.45);
        // Without ground below (edge over the void) the foot stays animated.
        assert_eq!(plan(0.0, &[None, up], 0.45, 0.5), (0.0, vec![0.0, 0.25]));
    }

    #[test]
    fn the_foot_follows_the_slope_up_to_the_limit() {
        let slope = Vec3::new(-15f32.to_radians().sin(), 0.0, 15f32.to_radians().cos());
        let q = tilt(slope, 30.0);
        assert!((q * UP - slope).length() < 1e-5);
        let steep = Vec3::new(-60f32.to_radians().sin(), 0.0, 60f32.to_radians().cos());
        let q = tilt(steep, 30.0);
        assert!(((q * UP).angle_between(UP).to_degrees() - 30.0).abs() < 1e-3);
        // A ceiling does not turn the foot.
        assert_eq!(tilt(-UP, 30.0), Quat::IDENTITY);
    }

    #[test]
    fn the_knee_bends_forward_even_with_a_straight_leg() {
        let (hip, knee, foot) = (UP * 0.9, UP * 0.5, UP * 0.1);
        let pole = knee_pole(hip, knee, foot, FORWARD);
        assert!(pole.x > 0.5, "{pole}");
        // Knee already bent backwards (odd pose): the pole follows it.
        let back = knee_pole(hip, Vec3::new(-0.2, 0.0, 0.5), foot, FORWARD);
        assert!(back.x < 0.0, "{back}");
        // The solver brings the foot to the target higher up with the knee in front.
        let target = foot + UP * 0.25;
        let (r_root, r_mid) = solve_two_bone(hip, knee, foot, target, pole);
        let nb = hip + r_root * (knee - hip);
        let nc = nb + r_mid * (r_root * (foot - knee));
        assert!((nc - target).length() < 1e-3 && nb.x > 0.0 && nc.z > foot.z, "{nb} {nc}");
    }

    #[test]
    fn a_foot_that_stands_is_held_and_let_go() {
        let (mut held, dt) = (Held::default(), 1.0 / 60.0);
        // The pose slides ahead at 1 m/s, a centimetre and a half a frame.
        let at = |frame: usize| Vec2::new(frame as f32 / 60.0, 0.0);
        let place = |held: &mut Held, frame: usize, stands: f32| at(frame) + held.follow(at(frame), Vec2::ZERO, stands, 0.1, dt);
        let start = place(&mut held, 0, 1.0);
        for frame in 1..6 {
            assert!(place(&mut held, frame, 1.0).distance(start) < 1e-5, "it stays");
        }
        // Too far: it goes back to the pose, without a jump, even if the clip has it still.
        let mut before = place(&mut held, 6, 1.0);
        for frame in 7..18 {
            let now = place(&mut held, frame, 1.0);
            assert!(now.distance(before) < 0.04, "{frame}: {before} {now}");
            before = now;
        }
        // And is held again there.
        let steps: Vec<f32> = (18..40).map(|frame| { let now = place(&mut held, frame, 1.0); let step = now.distance(before); before = now; step }).collect();
        assert!(steps.iter().any(|step| *step < 1e-5), "{steps:?}");
        // Put somewhere else, it is not pulled back.
        assert_eq!(held.follow(Vec2::new(50.0, 0.0), Vec2::ZERO, 1.0, 0.1, dt), Vec2::ZERO);
    }

    /// How far the foot of a leg goes from its pose in a second, on who goes at `goes` metres
    /// per second with clips that go at `clips`, on a floor that goes at `floor`.
    fn pulled(goes: f32, clips: f32, floor: f32) -> f32 {
        let at = Transform::from_xyz;
        let skeleton = Skeleton::from_bones(vec![
            ("pelvis".into(), None, at(0.0, 0.0, 0.8)),
            ("thigh".into(), Some(0), at(0.0, 0.1, 0.0).with_rotation(Quat::from_rotation_y(-0.35))),
            ("calf".into(), Some(1), at(0.0, 0.0, -0.42).with_rotation(Quat::from_rotation_y(0.7))),
            ("foot".into(), Some(2), at(0.0, 0.0, -0.42)),
        ]);
        let feet = FootIkRt {
            pelvis: Some(0),
            legs: vec![[1, 2, 3]],
            ray_above: 0.5,
            ray_below: 0.6,
            max_pelvis_drop: 0.45,
            max_foot_raise: 0.5,
            max_foot_angle: 30.0,
            forward: FORWARD,
            smoothing: 0.0,
            ground_layers: None,
            hold: 0.1,
            standing: vec![Some(0)],
        };
        let (mut state, dt, mut farthest) = (FootIkState::default(), 1.0 / 60.0, 0.0f32);
        for frame in 0..60 {
            let body = at((goes + floor) * dt * frame as f32, 0.0, 0.0);
            let mut bones: Vec<Transform> = skeleton.bones.iter().map(|b| b.rest).collect();
            let posed = world(&skeleton, &bones, body, 3).translation;
            let (carried, going) = (Vec3::X * floor * dt, Vec3::X * clips * dt);
            let around = Surroundings { model: body, body, airborne: false, carried, going, ..Surroundings::NOTHING };
            feet.apply(&mut state, 1.0, &skeleton, &mut bones, &around, &[1.0], dt);
            if frame > 20 {
                farthest = farthest.max(world(&skeleton, &bones, body, 3).translation.distance(posed));
            }
        }
        farthest
    }

    #[test]
    fn feet_are_held_on_who_goes_as_its_clips_do() {
        assert!(pulled(0.1, 0.0, 0.0) > 0.03, "slower clips: the foot stays while the body goes");
        assert!(pulled(1.0, 0.0, 0.0) < 0.02, "slides without a step: {}", pulled(1.0, 0.0, 0.0));
        assert!(pulled(0.0, 0.0, 2.0) < 1e-3, "on a platform: {}", pulled(0.0, 0.0, 2.0));
        // On the spot, with a clip that walks.
        assert!(goes_along(1.0, 1.0) == 0.0 && goes_along(0.5, 0.5) == 0.0 && goes_along(6.0, 6.0) == 0.0);
        assert!(goes_along(0.4, 1.5) == 1.0 && goes_along(1.0, 5.0) == 1.0);
    }
}
