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

/// The root bone track of a clip, for root motion: in the space of the model, whatever
/// scale and rotation the armature above the bone has.
#[derive(Clone, Debug, Default)]
pub struct RootTrack {
    pub fps: f32,
    pub translation: Vec<Vec3>,
    /// Rotation around Z from the rest pose (radians, unrolled).
    pub yaw: Vec<f32>,
}

impl RootTrack {
    /// The track of a bone of a clip; `None` if the clip does not move it. `space`: from the
    /// parent of the bone to the model, at rest.
    pub fn build(clip: &RawClip, bone: usize, rest: Transform, space: Transform) -> Option<Self> {
        let track = &clip.tracks[bone];
        if track.translation.is_empty() && track.rotation.is_empty() {
            return None;
        }
        let mut translation = Vec::with_capacity(clip.frames);
        let mut yaw = Vec::with_capacity(clip.frames);
        let mut previous: Option<f32> = None;
        for frame in 0..clip.frames {
            let local = clip.local(bone, rest, frame);
            translation.push(space.transform_point(local.translation));
            let mut y = yaw_of(space.rotation * local.rotation * (space.rotation * rest.rotation).inverse());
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

    /// How the character moves from `prev` to `time`, with `wraps` full loops in between: over
    /// the ground, seen from how it is turned at `prev`, and how much it turns.
    pub fn delta(&self, prev: f32, time: f32, wraps: u32) -> (Vec3, f32) {
        let step = |from: (Vec3, f32), to: (Vec3, f32)| ((Quat::from_rotation_z(-from.1) * (to.0 - from.0)).with_z(0.0), to.1 - from.1);
        let then = |a: (Vec3, f32), b: (Vec3, f32)| (a.0 + Quat::from_rotation_z(a.1) * b.0, a.1 + b.1);
        let (from, to) = (self.at(prev), self.at(time));
        if wraps == 0 {
            return step(from, to);
        }
        let (start, end) = (self.at(0.0), self.at(f32::MAX));
        // To the end of the clip, all of it again some times, and from its start.
        let around = (1..wraps).fold(step(from, end), |sum, _| then(sum, step(start, end)));
        then(around, step(start, to))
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

    /// The armature of a model from another engine through Blender: in centimetres, lying down.
    #[test]
    fn the_track_is_in_the_space_of_the_model() {
        let mut clip = RawClip::new(1.0, 1);
        let space = Transform { rotation: Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2), scale: Vec3::splat(0.01), ..Transform::IDENTITY };
        let back = space.compute_affine().inverse();
        let times: Vec<f32> = (0..clip.frames).map(|i| clip.time_of(i)).collect();
        clip.tracks[0].translation = times.iter().map(|t| back.transform_point3(Vec3::new(1.5, 0.5, 0.1) * *t)).collect();
        clip.tracks[0].rotation = times.iter().map(|t| space.rotation.inverse() * Quat::from_rotation_z(*t) * space.rotation).collect();
        let track = RootTrack::build(&clip, 0, Transform::default(), space).unwrap();
        let (place, yaw) = track.at(1.0);
        assert!(place.distance(Vec3::new(1.5, 0.5, 0.1)) < 1e-3 && (yaw - 1.0).abs() < 1e-3, "{place} {yaw}");
    }

    #[test]
    fn track_and_delta_with_loop() {
        let mut clip = RawClip::new(1.0, 1);
        let times: Vec<f32> = (0..clip.frames).map(|i| clip.time_of(i)).collect();
        clip.tracks[0].translation = times.iter().map(|t| Vec3::new(2.0, 0.0, 0.5) * *t).collect();
        clip.tracks[0].rotation = times.iter().map(|t| Quat::from_rotation_z(*t)).collect();
        let track = RootTrack::build(&clip, 0, Transform::default(), Transform::default()).unwrap();
        assert!((track.distance() - 2.0).abs() < 1e-4);
        // It slides along X of the clip while it turns: at 0.25 that is 0.25 rad to its left.
        let (d, yaw) = track.delta(0.25, 0.75, 0);
        assert!(d.distance(Quat::from_rotation_z(-0.25) * Vec3::X) < 1e-3 && (yaw - 0.5).abs() < 1e-3, "{d} {yaw}");
        // From 0.9 to 0.1 going through the end: 0.2 of a cycle.
        let (d, yaw) = track.delta(0.9, 0.1, 1);
        // It starts again along X, which is by then ahead of where the first part left it.
        let expected = (Quat::from_rotation_z(-0.9) * Vec3::X + Quat::from_rotation_z(0.1) * Vec3::X) * 0.2;
        assert!(d.distance(expected) < 1e-3 && (yaw - 0.2).abs() < 1e-3, "{d} {expected}");
    }

    #[test]
    fn a_clip_that_turns_goes_around_a_circle() {
        // Ahead at 2 m/s and to the right by half a turn a second.
        let mut clip = RawClip::new(1.0, 1);
        let (radius, turn) = (2.0 / std::f32::consts::PI, std::f32::consts::PI);
        let times: Vec<f32> = (0..clip.frames).map(|i| clip.time_of(i)).collect();
        clip.tracks[0].translation = times.iter().map(|t| Vec3::new((t * turn).sin(), 1.0 - (t * turn).cos(), 0.0) * radius).collect();
        clip.tracks[0].rotation = times.iter().map(|t| Quat::from_rotation_z(t * turn)).collect();
        let track = RootTrack::build(&clip, 0, Transform::default(), Transform::default()).unwrap();
        // Frame by frame, as a character does, for two times around the clip: back to the start.
        let (mut place, mut yaw, mut time) = (Vec3::ZERO, 0.0f32, 0.0f32);
        for _ in 0..120 {
            let next = time + 1.0 / 60.0;
            let (d, y) = track.delta(time, next.fract(), next as u32);
            assert!(d.x > 0.0 && d.y.abs() < d.x * 0.1, "always ahead of itself: {d}");
            place += Quat::from_rotation_z(yaw) * d;
            yaw += y;
            time = next.fract();
        }
        assert!(place.length() < 0.02 && (yaw - 2.0 * turn).abs() < 1e-2, "{place} {yaw}");
    }

    #[test]
    fn yaw_and_strip() {
        let rest = Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2);
        let q = Quat::from_rotation_z(0.7) * rest;
        assert!((yaw_of(q * rest.inverse()) - 0.7).abs() < 1e-5);
        assert!(strip_yaw(q, rest).angle_between(rest) < 1e-4);
    }
}
