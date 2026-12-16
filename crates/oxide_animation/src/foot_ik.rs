//! Foot IK on the ground: feet rest on slopes and steps, the
//! pelvis drops as much as the lowest foot needs.
//!
//! The animation is made on a flat floor, the plane of the model's origin
//! (the parent of the root bone). For each foot a vertical ray is cast at the
//! animated foot's position and it measures how far the real ground is
//! above or below that plane: the foot moves by that amount, and keeps its
//! height from the ground. So a foot lifted in a step stays lifted (no need to
//! detect when a foot is planted) and on a plane nothing changes.
//!
//! The pelvis drops by the height difference of the lowest foot (up to
//! `max_pelvis_drop`): on a step the lower leg reaches the ground without
//! stretching. The foot turns towards the ground normal, within
//! `max_foot_angle`. Everything is damped over time, and in the air (character
//! controller not grounded) the weight goes to zero.
//!
//! Runs after root motion and before [`solve_ik`](crate::ik::solve_ik): the
//! user's `TwoBoneIk` chains (the hands) start from the pose with the feet
//! already planted.

use crate::animator::AnimatorRuntime;
use crate::ik::{global_of, solve_two_bone};
use bevy::prelude::*;
use oxide_axes::{FORWARD, UP};
use oxide_physics::{CharacterState, PhysicsQuery, QueryFilter};

/// The character's feet on the physics ground.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default, Clone)]
pub struct FootIk {
    pub enabled: bool,
    /// The bone that lowers (the pelvis).
    pub pelvis: String,
    pub legs: Vec<FootIkLeg>,
    /// How far above the foot the ray starts (metres): steps higher
    /// than this are not seen.
    pub ray_above: f32,
    /// How far below the animation plane the ground is searched (metres).
    pub ray_below: f32,
    /// How much the pelvis can drop (metres).
    pub max_pelvis_drop: f32,
    /// How much a foot can rise above its animated pose (metres).
    pub max_foot_raise: f32,
    /// Maximum angle of the foot relative to the plane (degrees).
    pub max_foot_angle: f32,
    /// The front of the character in the space of the animated entity (+X for
    /// a model as it is imported): the knees bend this way when the leg of the
    /// pose is straight.
    pub forward: Vec3,
    /// Seconds to follow a change of ground or of weight.
    pub smoothing: f32,
    /// 0 = animation, 1 = feet on the ground.
    pub weight: f32,
    /// Collision layer bits of the ground; `None` = all.
    pub ground_layers: Option<u32>,
    #[reflect(ignore)]
    pub state: FootIkState,
}

/// A leg: thigh, knee, foot.
#[derive(Reflect, Clone, Debug, Default)]
pub struct FootIkLeg {
    pub thigh: String,
    pub calf: String,
    pub foot: String,
}

/// Values damped between one frame and the next.
#[derive(Clone, Debug, Default)]
pub struct FootIkState {
    pub weight: f32,
    /// Movement of the pelvis along Z (metres, ≤ 0).
    pub pelvis: f32,
    /// Per leg: ground height difference and normal.
    pub feet: Vec<(f32, Vec3)>,
}

impl Default for FootIk {
    fn default() -> Self {
        Self {
            enabled: true,
            pelvis: "pelvis".into(),
            legs: vec![
                FootIkLeg { thigh: "thigh_l".into(), calf: "calf_l".into(), foot: "foot_l".into() },
                FootIkLeg { thigh: "thigh_r".into(), calf: "calf_r".into(), foot: "foot_r".into() },
            ],
            ray_above: 0.5,
            ray_below: 0.6,
            max_pelvis_drop: 0.45,
            max_foot_raise: 0.5,
            max_foot_angle: 30.0,
            forward: FORWARD,
            smoothing: 0.08,
            weight: 1.0,
            ground_layers: None,
            state: FootIkState::default(),
        }
    }
}

impl FootIk {
    /// The bones with Mixamo names (`mixamorig:` included).
    pub fn mixamo() -> Self {
        Self {
            pelvis: "mixamorig:Hips".into(),
            legs: vec![
                FootIkLeg { thigh: "mixamorig:LeftUpLeg".into(), calf: "mixamorig:LeftLeg".into(), foot: "mixamorig:LeftFoot".into() },
                FootIkLeg { thigh: "mixamorig:RightUpLeg".into(), calf: "mixamorig:RightLeg".into(), foot: "mixamorig:RightFoot".into() },
            ],
            ..default()
        }
    }
}

/// The ground under a foot: contact height and normal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ground {
    pub height: f32,
    pub normal: Vec3,
}

/// Height differences of the feet relative to the animation plane and drop of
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

/// The knee pole: on the side where the pose already bends it, or in front
/// if the leg is straight.
pub fn knee_pole(hip: Vec3, knee: Vec3, foot: Vec3, forward: Vec3) -> Vec3 {
    let length = (knee - hip).length() + (foot - knee).length();
    let bent = knee - (hip + foot) * 0.5;
    let toward = (bent + forward.normalize_or(FORWARD) * 0.05 * length).normalize_or(forward);
    knee + toward * length
}

/// The first `CharacterState` from the entity upwards: says whether the character is grounded.
fn grounded(entity: Entity, states: &Query<&CharacterState>, parents: &Query<&ChildOf>) -> Option<bool> {
    let mut cursor = Some(entity);
    while let Some(e) = cursor {
        if let Ok(state) = states.get(e) {
            return Some(state.grounded);
        }
        cursor = parents.get(e).ok().map(ChildOf::parent);
    }
    None
}

/// Feet and pelvis of all characters with `FootIk`, in parallel.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_foot_ik(
    time: Res<Time>,
    mut animators: Query<(Entity, &AnimatorRuntime, &mut FootIk)>,
    transforms: Query<&mut Transform>,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
    states: Query<&CharacterState>,
    physics: PhysicsQuery,
) {
    let dt = time.delta_secs();
    animators.par_iter_mut().for_each(|(entity, runtime, mut foot_ik)| {
        let Some(compiled) = &runtime.compiled else { return };
        let bone = |name: &str| compiled.skeleton.index(name).and_then(|i| runtime.bones.get(i).copied().flatten());
        // SAFETY: as in `solve_ik`: each bone belongs to a single skeleton and each
        // skeleton to a single animated entity; only its own bones are written.
        let transforms: &Query<&mut Transform> = &transforms;
        let get = |e: Entity| -> Option<Mut<Transform>> { unsafe { transforms.get_unchecked(e).ok() } };
        let global = |e: Entity| global_of(e, transforms, &parents, &globals, entity);

        let ik = foot_ik.as_mut();
        let k = if ik.smoothing > 0.0 { (dt / ik.smoothing).min(1.0) } else { 1.0 };
        let wanted = if ik.enabled && grounded(entity, &states, &parents) != Some(false) { ik.weight.clamp(0.0, 1.0) } else { 0.0 };
        ik.state.weight += (wanted - ik.state.weight) * k;
        ik.state.feet.resize(ik.legs.len(), (0.0, UP));
        if ik.state.weight <= 1e-3 {
            ik.state.pelvis = 0.0;
            ik.state.feet.iter_mut().for_each(|f| *f = (0.0, UP));
            return;
        }

        // The animation plane: the origin of the root bone's parent.
        let Some(root) = compiled.skeleton.bones.iter().position(|b| b.parent.is_none()) else { return };
        let frame = runtime.bones[root].and_then(|r| parents.get(r).ok()).map(ChildOf::parent).or(runtime.player);
        let Some(frame) = frame.and_then(|f| global(f)) else { return };
        let floor = frame.translation.z;
        let body = global(entity).unwrap_or_default();
        let forward = body.rotation * ik.forward;

        // Leg bones and ground under each foot.
        let mut exclude = vec![entity];
        let mut cursor = parents.get(entity).ok().map(ChildOf::parent);
        while let Some(e) = cursor {
            exclude.push(e);
            cursor = parents.get(e).ok().map(ChildOf::parent);
        }
        let mut filter = QueryFilter::excluding(exclude).without_sensors();
        filter.layers = ik.ground_layers;
        let legs: Vec<Option<(Entity, Entity, Entity)>> = ik.legs.iter().map(|leg| Some((bone(&leg.thigh)?, bone(&leg.calf)?, bone(&leg.foot)?))).collect();
        let grounds: Vec<Option<Ground>> = legs
            .iter()
            .map(|leg| {
                let (_, _, foot) = (*leg)?;
                let at = global(foot)?.translation;
                let origin = at.with_z(at.z.max(floor) + ik.ray_above);
                let reach = origin.z - floor + ik.ray_below;
                let hit = physics.raycast(origin, Dir3::NEG_Z, reach, &filter)?;
                // Started inside a collider: the ground is higher than the ray.
                (hit.distance > 0.0).then_some(Ground { height: hit.point.z, normal: hit.normal })
            })
            .collect();
        let (pelvis, deltas) = plan(floor, &grounds, ik.max_pelvis_drop, ik.max_foot_raise);
        ik.state.pelvis += (pelvis - ik.state.pelvis) * k;
        for (i, delta) in deltas.iter().enumerate() {
            let normal = grounds[i].map_or(UP, |g| g.normal);
            let (d, n) = &mut ik.state.feet[i];
            *d += (delta - *d) * k;
            *n = n.lerp(normal, k).normalize_or(UP);
        }
        let weight = ik.state.weight;

        // The pelvis goes down along Z of the world.
        if let Some(p) = bone(&ik.pelvis)
            && let Some(parent) = parents.get(p).ok().and_then(|c| global(c.parent()))
            && let Some(mut t) = get(p)
        {
            let world = UP * ik.state.pelvis * weight;
            t.translation += (parent.rotation.inverse() * world) / parent.scale.max(Vec3::splat(1e-6));
        }

        // The legs: the animated foot moved by the height difference of its ground.
        for (i, leg) in legs.iter().enumerate() {
            let Some((ra, rb, rc)) = *leg else { continue };
            let (Some(ga), Some(gb), Some(gc)) = (global(ra), global(rb), global(rc)) else { continue };
            let (delta, normal) = ik.state.feet[i];
            // After the pelvis drops, the animated foot has dropped with it.
            let animated = gc.translation - UP * ik.state.pelvis * weight;
            let target = animated + UP * delta * weight;
            let pole = knee_pole(ga.translation, gb.translation, gc.translation, forward);
            let (r_root, r_mid) = solve_two_bone(ga.translation, gb.translation, gc.translation, target, pole);
            let parent_a = ga.rotation * get(ra).map(|t| t.rotation).unwrap_or_default().inverse();
            let new_ga = r_root * ga.rotation;
            let new_gb = r_mid * r_root * gb.rotation;
            let foot = Quat::IDENTITY.slerp(tilt(normal, ik.max_foot_angle), weight) * gc.rotation;
            if let Some(mut t) = get(ra) {
                t.rotation = (parent_a.inverse() * new_ga).normalize();
            }
            if let Some(mut t) = get(rb) {
                t.rotation = (new_ga.inverse() * new_gb).normalize();
            }
            if let Some(mut t) = get(rc) {
                t.rotation = (new_gb.inverse() * foot).normalize();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_changes_on_a_plane() {
        let flat = Some(Ground { height: 0.0, normal: UP });
        assert_eq!(plan(0.0, &[flat, flat], 0.45, 0.5), (0.0, vec![0.0, 0.0]));
        assert_eq!(tilt(UP, 30.0), Quat::IDENTITY);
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
}
