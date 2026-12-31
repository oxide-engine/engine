//! Poses: the local transform of every bone of a model, with the values of the
//! curves and of the morph targets beside them. The nodes of the graph take
//! poses and give poses.
//!
//! A pose can also be a **difference** (for additive nodes): translations and
//! scales to add, rotations to multiply on the left. [`Pose::zero_difference`]
//! changes nothing.

use bevy::prelude::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pose {
    /// Relative to the parent, in the order of the skeleton.
    pub bones: Vec<Transform>,
    /// Values of the curves of the graph. `NAN`: nothing here has that curve.
    pub curves: Vec<f32>,
    /// Weights of the morph targets, all meshes one after the other.
    pub morphs: Vec<f32>,
}

/// The rotation half way (`t`) by the shortest way. Normalized linear: for the
/// angles between two poses it goes the way of `slerp`, and costs a fraction.
#[inline]
pub fn nlerp(a: Quat, b: Quat, t: f32) -> Quat {
    let b = if a.dot(b) < 0.0 { -b } else { b };
    Quat::from_vec4(Vec4::from(a) * (1.0 - t) + Vec4::from(b) * t).normalize()
}

#[inline]
pub fn blend_transform(a: &Transform, b: &Transform, t: f32) -> Transform {
    Transform { translation: a.translation.lerp(b.translation, t), rotation: nlerp(a.rotation, b.rotation, t), scale: a.scale.lerp(b.scale, t) }
}

fn blend_curve(a: f32, b: f32, t: f32) -> f32 {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => f32::NAN,
        // A clip without the curve counts as zero.
        (false, true) => a * (1.0 - t),
        (true, false) => b * t,
        (false, false) => a + (b - a) * t,
    }
}

impl Pose {
    pub fn zero_difference(bones: usize, curves: usize, morphs: usize) -> Self {
        let zero = Transform { translation: Vec3::ZERO, rotation: Quat::IDENTITY, scale: Vec3::ZERO };
        Self { bones: vec![zero; bones], curves: vec![f32::NAN; curves], morphs: vec![0.0; morphs] }
    }

    pub fn copy_from(&mut self, other: &Self) {
        self.bones.clone_from(&other.bones);
        self.curves.clone_from(&other.curves);
        self.morphs.clone_from(&other.morphs);
    }

    /// Towards `other` by `t` on every bone.
    pub fn blend(&mut self, other: &Self, t: f32) {
        for (a, b) in self.bones.iter_mut().zip(&other.bones) {
            *a = blend_transform(a, b, t);
        }
        for (a, b) in self.curves.iter_mut().zip(&other.curves) {
            *a = blend_curve(*a, *b, t);
        }
        for (a, b) in self.morphs.iter_mut().zip(&other.morphs) {
            *a += (b - *a) * t;
        }
    }

    /// Towards `other` by `t × mask`: the bones outside the mask stay. The curves
    /// that `other` has take part whole, the others stay.
    pub fn blend_masked(&mut self, other: &Self, t: f32, mask: &[f32]) {
        for ((a, b), m) in self.bones.iter_mut().zip(&other.bones).zip(mask) {
            let t = t * m;
            if t >= 1.0 {
                *a = *b;
            } else if t > 0.0 {
                *a = blend_transform(a, b, t);
            }
        }
        for (a, b) in self.curves.iter_mut().zip(&other.curves) {
            if !b.is_nan() {
                *a = blend_curve(*a, *b, t);
            }
        }
        for (a, b) in self.morphs.iter_mut().zip(&other.morphs) {
            *a += (b - *a) * t;
        }
    }

    /// Adds a difference, `t × mask` of it (no mask: every bone).
    pub fn add(&mut self, difference: &Self, t: f32, mask: Option<&[f32]>) {
        for (i, (a, d)) in self.bones.iter_mut().zip(&difference.bones).enumerate() {
            let t = mask.map_or(t, |m| t * m[i]);
            if t <= 0.0 {
                continue;
            }
            a.translation += d.translation * t;
            a.rotation = (nlerp(Quat::IDENTITY, d.rotation, t) * a.rotation).normalize();
            a.scale += d.scale * t;
        }
        for (a, d) in self.curves.iter_mut().zip(&difference.curves) {
            if !d.is_nan() {
                *a = if a.is_nan() { 0.0 } else { *a } + d * t;
            }
        }
        for (a, d) in self.morphs.iter_mut().zip(&difference.morphs) {
            *a += d * t;
        }
    }

    /// From a pose to its difference from `reference`.
    pub fn subtract(&mut self, reference: &[Transform]) {
        for (a, r) in self.bones.iter_mut().zip(reference) {
            a.translation -= r.translation;
            a.rotation = (a.rotation * r.rotation.inverse()).normalize();
            a.scale -= r.scale;
        }
    }

    /// First of a weighted sum: the others come with [`Self::accumulate`], and
    /// [`Self::finish_sum`] ends it.
    pub fn start_sum(&mut self, weight: f32) {
        for a in &mut self.bones {
            a.translation *= weight;
            a.rotation = Quat::from_vec4(Vec4::from(a.rotation) * weight);
            a.scale *= weight;
        }
        self.curves.iter_mut().for_each(|c| *c *= weight);
        self.morphs.iter_mut().for_each(|m| *m *= weight);
    }

    pub fn accumulate(&mut self, other: &Self, weight: f32) {
        for (a, b) in self.bones.iter_mut().zip(&other.bones) {
            a.translation += b.translation * weight;
            let (qa, qb) = (Vec4::from(a.rotation), Vec4::from(b.rotation));
            let sign = if qa.dot(qb) < 0.0 { -weight } else { weight };
            a.rotation = Quat::from_vec4(qa + qb * sign);
            a.scale += b.scale * weight;
        }
        for (a, b) in self.curves.iter_mut().zip(&other.curves) {
            if !b.is_nan() {
                *a = if a.is_nan() { 0.0 } else { *a } + b * weight;
            }
        }
        for (a, b) in self.morphs.iter_mut().zip(&other.morphs) {
            *a += b * weight;
        }
    }

    pub fn finish_sum(&mut self, total: f32) {
        let k = if total > 0.0 { 1.0 / total } else { 1.0 };
        let scale = (k - 1.0).abs() > 1e-5;
        for a in &mut self.bones {
            if scale {
                a.translation *= k;
                a.scale *= k;
            }
            a.rotation = a.rotation.normalize();
        }
        if scale {
            self.curves.iter_mut().for_each(|c| *c *= k);
            self.morphs.iter_mut().for_each(|m| *m *= k);
        }
    }
}

/// Poses to use again: evaluating a graph does not allocate.
#[derive(Default)]
pub struct PosePool {
    free: Vec<Pose>,
}

impl PosePool {
    /// A pose with whatever was left in it: who takes it writes all of it.
    pub fn take(&mut self) -> Pose {
        self.free.pop().unwrap_or_default()
    }

    pub fn give(&mut self, pose: Pose) {
        if self.free.len() < 32 {
            self.free.push(pose);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(x: f32, angle: f32, curve: f32) -> Pose {
        let bone = Transform { translation: Vec3::new(x, 0.0, 0.0), rotation: Quat::from_rotation_z(angle), scale: Vec3::ONE };
        Pose { bones: vec![bone; 2], curves: vec![curve], morphs: vec![x] }
    }

    #[test]
    fn a_sum_is_the_blend() {
        let (a, b, c) = (pose(0.0, 0.0, 1.0), pose(1.0, 0.4, f32::NAN), pose(3.0, -0.2, 3.0));
        let mut sum = a.clone();
        sum.start_sum(0.25);
        sum.accumulate(&b, 0.25);
        sum.accumulate(&c, 0.5);
        sum.finish_sum(1.0);
        assert!((sum.bones[0].translation.x - 1.75).abs() < 1e-5);
        assert!((sum.curves[0] - 1.75).abs() < 1e-5, "without the curve it counts as zero");
        assert!((sum.morphs[0] - 1.75).abs() < 1e-5);
        assert!(sum.bones[0].rotation.is_normalized());

        let mut half = a;
        half.blend(&b, 0.5);
        assert!(half.bones[1].rotation.angle_between(Quat::from_rotation_z(0.2)) < 1e-4);
    }

    #[test]
    fn a_rotation_and_its_opposite_sign_are_the_same() {
        let mut a = pose(0.0, 0.3, 0.0);
        let mut b = pose(0.0, 0.3, 0.0);
        b.bones[0].rotation = -b.bones[0].rotation;
        let expected = a.bones[0].rotation;
        a.start_sum(0.5);
        a.accumulate(&b, 0.5);
        a.finish_sum(1.0);
        assert!(a.bones[0].rotation.angle_between(expected) < 1e-3);
    }

    #[test]
    fn a_mask_keeps_the_other_bones() {
        let mut a = pose(0.0, 0.0, 2.0);
        a.blend_masked(&pose(2.0, 1.0, f32::NAN), 1.0, &[0.0, 0.5]);
        assert_eq!(a.bones[0].translation.x, 0.0);
        assert_eq!(a.bones[1].translation.x, 1.0);
        assert_eq!(a.curves[0], 2.0, "a layer without the curve leaves it");
    }

    #[test]
    fn adding_a_difference_gives_the_pose_back() {
        let (base, target) = (pose(1.0, 0.2, 0.0), pose(2.5, 0.9, 0.0));
        let mut difference = target.clone();
        difference.subtract(&base.bones);
        let mut out = base.clone();
        out.add(&difference, 1.0, None);
        assert!(out.bones[0].translation.distance(target.bones[0].translation) < 1e-5);
        assert!(out.bones[0].rotation.angle_between(target.bones[0].rotation) < 1e-3);
        assert!(out.bones[0].scale.distance(Vec3::ONE) < 1e-5);
        let mut same = base.clone();
        same.add(&Pose::zero_difference(2, 1, 1), 1.0, Some(&[1.0, 1.0]));
        assert!(same.bones[0].rotation.angle_between(base.bones[0].rotation) < 1e-3 && same.bones[0].scale == Vec3::ONE);
    }
}
