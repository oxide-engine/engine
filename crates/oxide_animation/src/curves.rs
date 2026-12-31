//! Reading the curves of Bevy's `AnimationClip`s (what the glTF loader gives),
//! and the track of the root bone for root motion.

use bevy::animation::VariableCurve;
use bevy::animation::animation_curves::AnimatedField;
use crate::clip::RawClip;
use bevy::prelude::*;
use oxide_axes::ground;

type Field<T> = AnimatedField<Transform, T, fn(&mut Transform) -> &mut T>;

/// The `Transform` properties animated by glTF clips.
pub struct TransformFields {
    pub translation: Field<Vec3>,
    pub rotation: Field<Quat>,
    pub scale: Field<Vec3>,
}

impl Default for TransformFields {
    fn default() -> Self {
        Self {
            translation: AnimatedField::new_unchecked("translation", (|t: &mut Transform| &mut t.translation) as fn(&mut Transform) -> &mut Vec3),
            rotation: AnimatedField::new_unchecked("rotation", (|t: &mut Transform| &mut t.rotation) as fn(&mut Transform) -> &mut Quat),
            scale: AnimatedField::new_unchecked("scale", (|t: &mut Transform| &mut t.scale) as fn(&mut Transform) -> &mut Vec3),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Translation,
    Rotation,
    Scale,
}

impl TransformFields {
    pub fn channel(&self, curve: &VariableCurve) -> Option<Channel> {
        use bevy::animation::animation_curves::AnimatableProperty;
        let id = curve.0.evaluator_id();
        if id == self.translation.evaluator_id() {
            Some(Channel::Translation)
        } else if id == self.rotation.evaluator_id() {
            Some(Channel::Rotation)
        } else if id == self.scale.evaluator_id() {
            Some(Channel::Scale)
        } else {
            None
        }
    }
}

pub fn sample_vec3(curve: &VariableCurve, t: f32) -> Option<Vec3> {
    curve.0.sample_clamped(t).downcast::<Vec3>().ok().map(|v| *v)
}

pub fn sample_quat(curve: &VariableCurve, t: f32) -> Option<Quat> {
    curve.0.sample_clamped(t).downcast::<Quat>().ok().map(|v| v.normalize())
}

/// The root bone track of a clip, for root motion.
#[derive(Clone, Debug, Default)]
pub struct RootTrack {
    pub fps: f32,
    /// Position in the space of the bone's parent.
    pub translation: Vec<Vec3>,
    /// Rotation around Z from the rest pose (radians, unrolled).
    pub yaw: Vec<f32>,
}

impl RootTrack {
    /// The track of a bone of a clip; `None` if the clip does not move it.
    pub fn build(clip: &RawClip, bone: usize, rest: Transform) -> Option<Self> {
        let track = &clip.tracks[bone];
        if track.translation.is_empty() && track.rotation.is_empty() {
            return None;
        }
        let mut translation = Vec::with_capacity(clip.frames);
        let mut yaw = Vec::with_capacity(clip.frames);
        let mut previous: Option<f32> = None;
        for frame in 0..clip.frames {
            let local = clip.local(bone, rest, frame);
            translation.push(local.translation);
            let mut y = yaw_of(local.rotation * rest.rotation.inverse());
            // Unwrapped: no 2π jumps between one sample and the next.
            if let Some(p) = previous {
                while y - p > std::f32::consts::PI {
                    y -= std::f32::consts::TAU;
                }
                while y - p < -std::f32::consts::PI {
                    y += std::f32::consts::TAU;
                }
            }
            previous = Some(y);
            yaw.push(y);
        }
        Some(Self { fps: (clip.frames - 1) as f32 / clip.duration, translation, yaw })
    }

    pub fn at(&self, t: f32) -> (Vec3, f32) {
        if self.translation.is_empty() {
            return (Vec3::ZERO, 0.0);
        }
        let x = (t.max(0.0) * self.fps).min((self.translation.len() - 1) as f32);
        let i = x.floor() as usize;
        let j = (i + 1).min(self.translation.len() - 1);
        let f = x - i as f32;
        (self.translation[i].lerp(self.translation[j], f), self.yaw[i] + (self.yaw[j] - self.yaw[i]) * f)
    }

    /// Displacement (horizontal, in the parent's space) and rotation from `prev`
    /// to `time`, with `wraps` full loops in between.
    pub fn delta(&self, prev: f32, time: f32, wraps: u32) -> (Vec3, f32) {
        let (p0, y0) = self.at(prev);
        let (p1, y1) = self.at(time);
        let (start, ys) = self.at(0.0);
        let (end, ye) = (self.translation.last().copied().unwrap_or_default(), self.yaw.last().copied().unwrap_or_default());
        let mut d = p1 - p0;
        let mut dy = y1 - y0;
        if wraps > 0 {
            d += (end - start) * wraps as f32;
            dy += (ye - ys) * wraps as f32;
        }
        (d.with_z(0.0), dy)
    }

    /// Horizontal distance covered in one cycle.
    pub fn distance(&self) -> f32 {
        let (Some(a), Some(b)) = (self.translation.first(), self.translation.last()) else { return 0.0 };
        ground(*b - *a).length()
    }
}

/// The angle of a rotation around Z (its "yaw", from the swing-twist
/// decomposition).
pub fn yaw_of(q: Quat) -> f32 {
    let twist = Quat::from_xyzw(0.0, 0.0, q.z, q.w);
    if twist.length_squared() < 1e-12 {
        return 0.0;
    }
    let twist = twist.normalize();
    2.0 * twist.z.atan2(twist.w)
}

/// Removes from `q` the rotation around Z from `rest` (it only stays tilted
/// as in the clip).
pub fn strip_yaw(q: Quat, rest: Quat) -> Quat {
    let yaw = yaw_of(q * rest.inverse());
    (Quat::from_rotation_z(-yaw) * q).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn track_and_delta_with_loop() {
        let mut clip = RawClip::new(1.0, 1);
        let times: Vec<f32> = (0..clip.frames).map(|i| clip.time_of(i)).collect();
        clip.tracks[0].translation = times.iter().map(|t| Vec3::new(2.0, 0.0, 0.5) * *t).collect();
        clip.tracks[0].rotation = times.iter().map(|t| Quat::from_rotation_z(*t)).collect();
        let track = RootTrack::build(&clip, 0, Transform::default()).unwrap();
        assert!((track.distance() - 2.0).abs() < 1e-4);
        let (d, yaw) = track.delta(0.25, 0.75, 0);
        assert!((d.x - 1.0).abs() < 1e-3 && d.z == 0.0 && (yaw - 0.5).abs() < 1e-3, "{d} {yaw}");
        // From 0.9 to 0.1 going through the end: 0.2 of a cycle.
        let (d, _) = track.delta(0.9, 0.1, 1);
        assert!((d.x - 0.4).abs() < 1e-3, "{d}");
    }

    #[test]
    fn yaw_and_strip() {
        let rest = Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2);
        let q = Quat::from_rotation_z(0.7) * rest;
        assert!((yaw_of(q * rest.inverse()) - 0.7).abs() < 1e-5);
        assert!(strip_yaw(q, rest).angle_between(rest) < 1e-4);
    }
}
