//! Inertialization: a change of pose without a cross-fade. At the change the
//! difference between the pose that was on screen and the new one is measured,
//! with its speed, and dies out by itself while only the new animation plays
//! (D. Bollo, *Inertialization: High-Performance Animation Transitions in Gears
//! of War*, GDC 2018).
//!
//! Against a cross-fade: one animation to sample and not two, the feet of the old
//! one do not slide under the new one, and the movement goes on at its speed.

use crate::pose::Pose;
use bevy::prelude::*;

/// An amount that goes from its value and speed to zero, and arrives still: a
/// quintic with no jump in speed or acceleration at the end.
#[derive(Clone, Copy, Debug, Default)]
struct Decay {
    /// Coefficients from the fifth power down to the constant.
    k: [f32; 6],
    end: f32,
}

impl Decay {
    /// From `x` (≥ 0) moving at `v`, in at most `duration`.
    fn new(x: f32, v: f32, duration: f32) -> Self {
        if x < 1e-7 || duration <= 0.0 {
            return Self::default();
        }
        // Going away already: it would overshoot, it starts from still.
        let v = v.min(0.0);
        // Fast towards zero: it gets there earlier, or it would pass beyond.
        let end = if v < 0.0 { duration.min(-5.0 * x / v) } else { duration };
        let (t2, t3) = (end * end, end * end * end);
        let a = ((-8.0 * v * end - 20.0 * x) / t2).max(0.0);
        Self {
            k: [
                -(a * t2 + 6.0 * v * end + 12.0 * x) / (2.0 * t3 * t2),
                (3.0 * a * t2 + 16.0 * v * end + 30.0 * x) / (2.0 * t2 * t2),
                -(3.0 * a * t2 + 12.0 * v * end + 20.0 * x) / (2.0 * t3),
                a * 0.5,
                v,
                x,
            ],
            end,
        }
    }

    fn at(&self, t: f32) -> f32 {
        if t >= self.end { 0.0 } else { self.k.iter().fold(0.0, |sum, k| sum * t + k) }
    }
}

/// A difference along a direction that stays the same.
#[derive(Clone, Copy, Debug, Default)]
struct Offset {
    direction: Vec3,
    amount: Decay,
}

impl Offset {
    /// `last` and `before`: the difference at the last frame and at the one before it.
    fn new(last: Vec3, before: Vec3, dt: f32, duration: f32) -> Self {
        let x = last.length();
        if x < 1e-6 {
            return Self::default();
        }
        let direction = last / x;
        let v = if dt > 0.0 { (x - before.dot(direction)) / dt } else { 0.0 };
        Self { direction, amount: Decay::new(x, v, duration) }
    }

    fn at(&self, t: f32) -> Vec3 {
        self.direction * self.amount.at(t)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BoneOffset {
    translation: Offset,
    /// Axis × angle.
    rotation: Offset,
    scale: Offset,
}

/// Turns a change of pose into a movement. It sees every pose that goes by.
#[derive(Clone, Debug, Default)]
pub struct Inertializer {
    /// The last two poses given, and the time between them.
    last: Pose,
    before: Pose,
    last_dt: f32,
    /// Frame of `last`: older than the previous one, it is no longer what is seen.
    frame: Option<u64>,
    history: u8,
    pending: Option<f32>,
    elapsed: f32,
    duration: f32,
    bones: Vec<BoneOffset>,
    curves: Vec<Offset>,
    morphs: Vec<Offset>,
}

fn rotation_vector(from: Quat, to: Quat) -> Vec3 {
    let d = to * from.inverse();
    let d = if d.w < 0.0 { -d } else { d };
    d.to_scaled_axis()
}

fn value(x: f32) -> Vec3 {
    Vec3::new(if x.is_nan() { 0.0 } else { x }, 0.0, 0.0)
}

impl Inertializer {
    /// The next pose is a jump: absorb it in `duration` seconds.
    pub fn request(&mut self, duration: f32) {
        self.pending = Some(duration.max(0.0));
    }

    /// True while a jump is being absorbed.
    pub fn active(&self) -> bool {
        self.pending.is_some() || self.elapsed < self.duration
    }

    /// Takes the pose of the new animation and gives the one to show.
    pub fn apply(&mut self, pose: &mut Pose, dt: f32, frame: u64) {
        // Not evaluated for a while (a hidden layer): what it remembers was not on screen.
        if self.frame.is_none_or(|last| last + 1 < frame) || self.last.bones.len() != pose.bones.len() {
            self.history = 0;
            self.duration = 0.0;
            self.elapsed = 0.0;
        }
        if let Some(duration) = self.pending.take()
            && self.history > 0
        {
            self.start(pose, duration);
        }
        if self.elapsed < self.duration {
            self.elapsed += dt;
            let t = self.elapsed;
            for (bone, offset) in pose.bones.iter_mut().zip(&self.bones) {
                bone.translation += offset.translation.at(t);
                bone.rotation = (Quat::from_scaled_axis(offset.rotation.at(t)) * bone.rotation).normalize();
                bone.scale += offset.scale.at(t);
            }
            for (curve, offset) in pose.curves.iter_mut().zip(&self.curves) {
                let d = offset.at(t).x;
                if d != 0.0 {
                    *curve = if curve.is_nan() { d } else { *curve + d };
                }
            }
            for (morph, offset) in pose.morphs.iter_mut().zip(&self.morphs) {
                *morph += offset.at(t).x;
            }
        }
        self.frame = Some(frame);
        // Paused: the same instant again says nothing about the speed.
        if dt > 0.0 || self.history == 0 {
            std::mem::swap(&mut self.before, &mut self.last);
            self.last.copy_from(pose);
            self.last_dt = dt;
            self.history = (self.history + 1).min(2);
        }
    }

    fn start(&mut self, new: &Pose, duration: f32) {
        let dt = if self.history > 1 { self.last_dt } else { 0.0 };
        let before = if self.history > 1 { &self.before } else { &self.last };
        self.elapsed = 0.0;
        self.duration = duration;
        self.bones.clear();
        self.bones.extend(new.bones.iter().zip(&self.last.bones).zip(&before.bones).map(|((new, last), before)| BoneOffset {
            translation: Offset::new(last.translation - new.translation, before.translation - new.translation, dt, duration),
            rotation: Offset::new(rotation_vector(new.rotation, last.rotation), rotation_vector(new.rotation, before.rotation), dt, duration),
            scale: Offset::new(last.scale - new.scale, before.scale - new.scale, dt, duration),
        }));
        let floats = |new: &[f32], last: &[f32], before: &[f32], out: &mut Vec<Offset>| {
            out.clear();
            out.extend(new.iter().zip(last).zip(before).map(|((n, l), b)| Offset::new(value(*l) - value(*n), value(*b) - value(*n), dt, duration)));
        };
        floats(&new.curves, &self.last.curves, &before.curves, &mut self.curves);
        floats(&new.morphs, &self.last.morphs, &before.morphs, &mut self.morphs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    fn pose(x: f32, angle: f32) -> Pose {
        Pose { bones: vec![Transform::from_xyz(x, 0.0, 0.0).with_rotation(Quat::from_rotation_z(angle))], curves: vec![x], morphs: vec![] }
    }

    #[test]
    fn a_decay_ends_still_and_never_passes_zero() {
        for (x, v) in [(1.0, 0.0), (1.0, -3.0), (0.2, -20.0), (1.0, 5.0)] {
            let decay = Decay::new(x, v, 0.4);
            assert!((decay.at(0.0) - x).abs() < 1e-5);
            assert!(decay.at(0.4).abs() < 1e-4);
            let mut previous = x;
            for i in 1..=100 {
                let now = decay.at(0.4 * i as f32 / 100.0);
                assert!(now > -1e-3 * x && now <= previous + 1e-4, "x {x} v {v}: {now} after {previous}");
                previous = now;
            }
        }
    }

    #[test]
    fn a_jump_becomes_a_movement() {
        let mut inertia = Inertializer::default();
        let mut frame = 0;
        // Moving at 1 m/s, then a pose half a metre and one radian away.
        let mut shown = Vec::new();
        for i in 0..60 {
            let mut p = if i < 20 { pose(i as f32 * DT, 0.0) } else { pose(-0.2, 1.0) };
            if i == 20 {
                inertia.request(0.3);
            }
            inertia.apply(&mut p, DT, frame);
            frame += 1;
            shown.push((p.bones[0].translation.x, p.bones[0].rotation.to_scaled_axis().z, p.curves[0]));
        }
        for pair in shown.windows(2) {
            assert!((pair[1].0 - pair[0].0).abs() < 0.06, "{:?}", pair);
            assert!((pair[1].1 - pair[0].1).abs() < 0.15, "{:?}", pair);
            assert!((pair[1].2 - pair[0].2).abs() < 0.06, "{:?}", pair);
        }
        let (x, angle, curve) = shown[59];
        assert!((x + 0.2).abs() < 1e-4 && (angle - 1.0).abs() < 1e-3 && (curve + 0.2).abs() < 1e-4, "{x} {angle} {curve}");
    }

    #[test]
    fn what_was_hidden_is_not_remembered() {
        let mut inertia = Inertializer::default();
        inertia.apply(&mut pose(5.0, 0.0), DT, 1);
        inertia.request(0.3);
        let mut p = pose(0.0, 0.0);
        inertia.apply(&mut p, DT, 40);
        assert_eq!(p.bones[0].translation.x, 0.0);
        assert!(!inertia.active());
    }

    #[test]
    fn a_pause_holds_the_pose() {
        let mut inertia = Inertializer::default();
        for i in 0..5 {
            inertia.apply(&mut pose(1.0, 0.0), DT, i);
        }
        inertia.request(0.3);
        let mut shown = Vec::new();
        for i in 5..10 {
            let mut p = pose(0.0, 0.0);
            inertia.apply(&mut p, 0.0, i);
            shown.push(p.bones[0].translation.x);
        }
        assert!(shown.iter().all(|x| (x - 1.0).abs() < 1e-5), "{shown:?}");
    }
}
