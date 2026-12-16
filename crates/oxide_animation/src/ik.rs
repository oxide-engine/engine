//! Two-bone IK and look-at, after the animation and before the propagation of
//! transforms: they modify the local rotations of the animated bones.
//!
//! The global positions of the bones are rebuilt from the local `Transform`s
//! just written by the animation, starting from the `GlobalTransform` of the
//! animated entity's parent (from the previous frame: usually still).
//!
//! Entities are solved in parallel: each skeleton belongs to a single
//! animated entity, so tasks never touch the same bones.

use crate::animator::AnimatorRuntime;
use bevy::ecs::entity::Entity;
use bevy::prelude::*;
use oxide_axes::{BACK, FORWARD};

/// Two-bone chains (arm, leg) that reach a point.
#[derive(Component, Reflect, Clone, Debug, Default)]
#[reflect(Component, Default, Clone)]
pub struct TwoBoneIk {
    pub chains: Vec<IkChain>,
}

#[derive(Reflect, Clone, Debug)]
pub struct IkChain {
    pub enabled: bool,
    /// First bone (shoulder/thigh), middle bone (elbow/knee), tip.
    pub root: String,
    pub mid: String,
    pub tip: String,
    /// Target: an entity, or `point` in the world.
    pub target: Option<Entity>,
    pub point: Vec3,
    /// Where the middle joint bends to: a point in the world, or with
    /// `pole_local` from the root of the chain in the space of the animated
    /// entity: backwards (-X) for an elbow, forwards (+X) for a knee.
    pub pole: Vec3,
    pub pole_local: bool,
    /// 0 = animation, 1 = all IK.
    pub weight: f32,
    /// The tip keeps the animation's rotation in the world (for example the
    /// foot stays oriented as it was).
    pub keep_tip_rotation: bool,
}

impl Default for IkChain {
    fn default() -> Self {
        Self {
            enabled: true,
            root: String::new(),
            mid: String::new(),
            tip: String::new(),
            target: None,
            point: Vec3::ZERO,
            pole: BACK,
            pole_local: true,
            weight: 1.0,
            keep_tip_rotation: false,
        }
    }
}

/// Head (and neck, back) that turn towards a point.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default, Clone)]
pub struct LookAt {
    pub enabled: bool,
    #[entities]
    pub target: Option<Entity>,
    /// Point in the world if there is no target entity.
    pub point: Vec3,
    /// Height added to the target (look at the head, not the feet).
    pub target_offset: Vec3,
    /// Bones from the root to the head with the rotation share of each
    /// (the sum is usually 1).
    pub bones: Vec<(String, f32)>,
    pub weight: f32,
    /// Maximum angle relative to the body's direction (degrees).
    pub max_angle: f32,
    /// The front of the character in the space of the animated entity (+X for
    /// a model as it is imported).
    pub forward: Vec3,
    /// Seconds to follow a change of target or of weight.
    pub smoothing: f32,
    #[reflect(ignore)]
    pub current: Option<Vec3>,
    #[reflect(ignore)]
    pub current_weight: f32,
}

impl Default for LookAt {
    fn default() -> Self {
        Self {
            enabled: true,
            target: None,
            point: Vec3::ZERO,
            target_offset: Vec3::ZERO,
            bones: Vec::new(),
            weight: 1.0,
            max_angle: 75.0,
            forward: FORWARD,
            smoothing: 0.25,
            current: None,
            current_weight: 0.0,
        }
    }
}

/// Analytic solution: the rotations in the world to add to the root and middle
/// bone so that the tip reaches `target` (or as close as possible),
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
    // Bending plane: root, target and pole.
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
    // After the root, the tip is here; the middle bone brings it to the target.
    let c1 = a + r_root * (c - a);
    let r_mid = Quat::from_rotation_arc((c1 - new_b).normalize(), (new_c - new_b).normalize());
    (r_root, r_mid)
}

/// Global transform of an entity rebuilt from the local `Transform`s.
pub(crate) fn global_of(entity: Entity, transforms: &Query<&mut Transform>, parents: &Query<&ChildOf>, globals: &Query<&GlobalTransform>, stop: Entity) -> Option<Transform> {
    let mut chain = Vec::new();
    let mut cursor = entity;
    loop {
        chain.push(cursor);
        if cursor == stop {
            break;
        }
        cursor = parents.get(cursor).ok()?.parent();
    }
    let top = *chain.last()?;
    let mut global = parents.get(top).ok().and_then(|p| globals.get(p.parent()).ok()).map(GlobalTransform::compute_transform).unwrap_or_default();
    for e in chain.iter().rev() {
        global = global.mul_transform(*transforms.get(*e).ok()?);
    }
    Some(global)
}

/// IK and look-at of all animated entities.
pub(crate) fn solve_ik(
    time: Res<Time>,
    mut animators: Query<(Entity, &AnimatorRuntime, Option<&TwoBoneIk>, Option<&mut LookAt>)>,
    transforms: Query<&mut Transform>,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
) {
    let dt = time.delta_secs();
    animators.par_iter_mut().for_each(|(entity, runtime, ik, look)| {
        let Some(compiled) = &runtime.compiled else { return };
        let bone = |name: &str| compiled.skeleton.index(name).and_then(|i| runtime.bones.get(i).copied().flatten());
        // SAFETY: each bone belongs to a single skeleton, and each skeleton to
        // a single animated entity (one `DrivenBy` per `AnimationPlayer`): the
        // parallel tasks write disjoint `Transform`s. Reads go up
        // to the ancestors of the animated entity, which no task writes.
        let transforms: &Query<&mut Transform> = &transforms;
        let get = |e: Entity| -> Option<Mut<Transform>> { unsafe { transforms.get_unchecked(e).ok() } };
        let target_point = |target: Option<Entity>, point: Vec3| target.and_then(|t| globals.get(t).ok()).map(GlobalTransform::translation).unwrap_or(point);

        if let Some(ik) = ik {
            for chain in ik.chains.iter().filter(|c| c.enabled && c.weight > 0.0) {
                let (Some(ra), Some(rb), Some(rc)) = (bone(&chain.root), bone(&chain.mid), bone(&chain.tip)) else { continue };
                let (Some(ga), Some(gb), Some(gc)) =
                    (global_of(ra, transforms, &parents, &globals, entity), global_of(rb, transforms, &parents, &globals, entity), global_of(rc, transforms, &parents, &globals, entity))
                else {
                    continue;
                };
                let pole = if chain.pole_local {
                    let body = global_of(entity, transforms, &parents, &globals, entity).unwrap_or_default();
                    ga.translation + body.rotation * chain.pole
                } else {
                    chain.pole
                };
                let target = gc.translation.lerp(target_point(chain.target, chain.point), chain.weight.clamp(0.0, 1.0));
                let (r_root, r_mid) = solve_two_bone(ga.translation, gb.translation, gc.translation, target, pole);
                let parent_a = ga.rotation * get(ra).map(|t| t.rotation).unwrap_or_default().inverse();
                let new_ga = r_root * ga.rotation;
                let new_gb = r_mid * r_root * gb.rotation;
                if let Some(mut t) = get(ra) {
                    t.rotation = (parent_a.inverse() * new_ga).normalize();
                }
                if let Some(mut t) = get(rb) {
                    t.rotation = (new_ga.inverse() * new_gb).normalize();
                }
                if chain.keep_tip_rotation
                    && let Some(mut t) = get(rc)
                {
                    t.rotation = (new_gb.inverse() * gc.rotation).normalize();
                }
            }
        }

        if let Some(mut look) = look {
            let wanted_weight = if look.enabled { look.weight.clamp(0.0, 1.0) } else { 0.0 };
            let k = if look.smoothing > 0.0 { (dt / look.smoothing).min(1.0) } else { 1.0 };
            look.current_weight += (wanted_weight - look.current_weight) * k;
            if look.current_weight <= 1e-3 || look.bones.is_empty() {
                return;
            }
            let bones: Vec<(Entity, f32)> = look.bones.iter().filter_map(|(name, share)| Some((bone(name)?, *share))).collect();
            let Some(&(head, _)) = bones.last() else { return };
            let Some(head_global) = global_of(head, transforms, &parents, &globals, entity) else { return };
            let Some(body) = global_of(entity, transforms, &parents, &globals, entity) else { return };
            let goal = target_point(look.target, look.point) + look.target_offset;
            let smoothed = match look.current {
                Some(c) => c.lerp(goal, k),
                None => goal,
            };
            look.current = Some(smoothed);
            let forward = (body.rotation * look.forward).normalize_or(FORWARD);
            let wanted = (smoothed - head_global.translation).normalize_or(forward);
            // Angle limit relative to the front of the body.
            let max = look.max_angle.to_radians();
            let angle = forward.angle_between(wanted);
            let wanted = if angle > max { forward.slerp(wanted, max / angle) } else { wanted };
            let total = Quat::IDENTITY.slerp(Quat::from_rotation_arc(forward, wanted), look.current_weight);
            // Each bone takes its share, in the world, on top of its parents'.
            let mut applied = Quat::IDENTITY;
            for (e, share) in bones {
                let Some(g) = global_of(e, transforms, &parents, &globals, entity) else { continue };
                let Some(local) = get(e).map(|t| t.rotation) else { continue };
                let parent_old = g.rotation * local.inverse();
                let parent_new = applied * parent_old;
                let step = Quat::IDENTITY.slerp(total, share.clamp(0.0, 1.0));
                let new_global = step * applied * g.rotation;
                applied = step * applied;
                if let Some(mut t) = get(e) {
                    t.rotation = (parent_new.inverse() * new_global).normalize();
                }
            }
        }
    });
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
}
