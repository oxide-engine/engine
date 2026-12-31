//! The clips as the graph plays them.
//!
//! [`RawClip`] is a clip of a skeleton as plain samples, [`RAW_FPS`] per
//! second: read from the glTF, or made by a retarget. [`ClipData`] is the same
//! clip compressed, and is what stays in memory:
//!
//! - a channel that does not move is one value, and nothing if it is the rest pose;
//! - of the others only one sample every 2, 4, 8… is kept, as long as the ones
//!   left out come back from their neighbours within [`TOLERANCE`]. The error of a
//!   rotation is measured where it shows: at the farthest bone it carries;
//! - a rotation takes 6 bytes (the three smallest components), a translation or
//!   a scale 6 bytes inside the range of its channel.
//!
//! Samples are evenly spaced, so any time of the clip is reached at the same
//! cost: no search, no memory of the last position.

use crate::curves::{Channel, TransformFields, sample_quat, sample_vec3};
use crate::pose::{Pose, nlerp};
use crate::skeleton::Skeleton;
use bevy::animation::AnimationClip;
use bevy::animation::prelude::WeightsCurveSample;
use bevy::prelude::*;

/// Samples per second of a [`RawClip`].
pub const RAW_FPS: f32 = 60.0;
/// How far from the original a sample may be, in metres.
pub const TOLERANCE: f32 = 1e-4;
/// A bone turns at least the skin around it: the shortest lever for its error.
const MIN_REACH: f32 = 0.03;
/// At most one sample kept every 2⁵.
const MAX_STRIDE: u32 = 5;

/// The channels of a bone, one value per frame; empty: not animated.
#[derive(Clone, Debug, Default)]
pub struct RawTrack {
    pub translation: Vec<Vec3>,
    pub rotation: Vec<Quat>,
    pub scale: Vec<Vec3>,
    /// Morph target weights of the mesh of this node, all targets for each frame.
    pub morphs: Vec<Vec<f32>>,
}

#[derive(Clone, Debug, Default)]
pub struct RawClip {
    pub duration: f32,
    /// Evenly spaced from 0 to `duration`, both included: at least 2.
    pub frames: usize,
    /// Aligned with the bones of the skeleton.
    pub tracks: Vec<RawTrack>,
}

impl RawClip {
    pub fn new(duration: f32, bones: usize) -> Self {
        let frames = (duration * RAW_FPS - 1e-3).ceil().max(1.0) as usize + 1;
        Self { duration, frames, tracks: vec![RawTrack::default(); bones] }
    }

    pub fn time_of(&self, frame: usize) -> f32 {
        self.duration * frame as f32 / (self.frames - 1) as f32
    }

    /// Reads a clip of Bevy on the bones of `skeleton`. One with a single key is a pose
    /// that stands still.
    pub fn from_bevy(fields: &TransformFields, skeleton: &Skeleton, clip: &AnimationClip) -> Self {
        let mut out = Self::new(clip.duration().max(1.0 / RAW_FPS), skeleton.bones.len());
        let times: Vec<f32> = (0..out.frames).map(|i| out.time_of(i)).collect();
        for (bone, track) in skeleton.bones.iter().zip(&mut out.tracks) {
            for curve in clip.curves_for_target(bone.target).into_iter().flatten() {
                match fields.channel(curve) {
                    Some(Channel::Translation) => track.translation = times.iter().map(|&t| sample_vec3(curve, t).unwrap_or(bone.rest.translation)).collect(),
                    Some(Channel::Rotation) => track.rotation = times.iter().map(|&t| sample_quat(curve, t).unwrap_or(bone.rest.rotation)).collect(),
                    Some(Channel::Scale) => track.scale = times.iter().map(|&t| sample_vec3(curve, t).unwrap_or(bone.rest.scale)).collect(),
                    None => {
                        let weights = |t: f32| curve.0.sample_clamped(t).downcast::<WeightsCurveSample>().ok().map(|w| w.0);
                        track.morphs = times.iter().map_while(|&t| weights(t)).collect();
                    }
                }
            }
        }
        out
    }

    /// The local transform of a bone at a frame.
    pub fn local(&self, bone: usize, rest: Transform, frame: usize) -> Transform {
        let track = &self.tracks[bone];
        Transform {
            translation: track.translation.get(frame).copied().unwrap_or(rest.translation),
            rotation: track.rotation.get(frame).copied().unwrap_or(rest.rotation),
            scale: track.scale.get(frame).copied().unwrap_or(rest.scale),
        }
    }

    /// Bytes of the samples as they are.
    pub fn bytes(&self) -> usize {
        self.tracks.iter().map(|t| t.translation.len() * 12 + t.rotation.len() * 16 + t.scale.len() * 12 + t.morphs.iter().map(|m| m.len() * 4).sum::<usize>()).sum()
    }
}

/// Where the kept samples of a channel are.
#[derive(Clone, Copy, Debug)]
struct Keys {
    bone: u16,
    /// One sample kept every `1 << stride` frames, and the last one.
    stride: u8,
    offset: u32,
}

/// A channel of vectors: the samples are fractions of its range.
#[derive(Clone, Copy, Debug)]
struct VecKeys {
    keys: Keys,
    min: Vec3,
    step: Vec3,
}

#[derive(Clone, Debug)]
struct MorphKeys {
    /// Place in [`Pose::morphs`].
    at: usize,
    count: usize,
    /// One row per frame.
    values: Vec<f32>,
}

/// A curve: a value that goes with the clip, for the game and the graph.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveKeys {
    /// Place in [`Pose::curves`].
    pub at: usize,
    /// (second, value), in order of time.
    pub keys: Vec<(f32, f32)>,
}

impl CurveKeys {
    pub fn sample(&self, t: f32) -> f32 {
        let next = self.keys.partition_point(|(time, _)| *time <= t);
        let Some(&(t0, v0)) = self.keys.get(next.saturating_sub(1)) else { return 0.0 };
        match self.keys.get(next) {
            Some(&(t1, v1)) if next > 0 && t1 > t0 => v0 + (v1 - v0) * (t - t0) / (t1 - t0),
            _ => v0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ClipData {
    pub duration: f32,
    frames: u32,
    rotation_at_rest: Vec<(u16, Quat)>,
    translation_at_rest: Vec<(u16, Vec3)>,
    scale_at_rest: Vec<(u16, Vec3)>,
    rotations: Vec<Keys>,
    translations: Vec<VecKeys>,
    scales: Vec<VecKeys>,
    data: Vec<[u16; 3]>,
    morphs: Vec<MorphKeys>,
    pub curves: Vec<CurveKeys>,
}

/// Which of the morph weights of a pose belong to which node.
#[derive(Clone, Debug, Default)]
pub struct MorphLayout {
    /// (bone, first weight, how many).
    pub meshes: Vec<(usize, usize, usize)>,
    pub total: usize,
}

impl MorphLayout {
    /// The meshes with morph targets that some of the clips animate.
    pub fn of<'a>(clips: impl Iterator<Item = &'a RawClip>) -> Self {
        let mut out = Self::default();
        for clip in clips {
            for (bone, track) in clip.tracks.iter().enumerate() {
                let count = track.morphs.first().map_or(0, Vec::len);
                if count > 0 && !out.meshes.iter().any(|(b, _, _)| *b == bone) {
                    out.meshes.push((bone, out.total, count));
                    out.total += count;
                }
            }
        }
        out
    }
}

/// The angle between two rotations. `Quat::angle_between` goes through the arc
/// cosine, which cannot tell apart less than 5e-4 rad.
fn angle(a: Quat, b: Quat) -> f32 {
    let d = a.inverse() * b;
    2.0 * d.xyz().length().atan2(d.w.abs())
}

const HALF_SQRT: f32 = std::f32::consts::FRAC_1_SQRT_2;
const FIFTEEN_BITS: f32 = 32767.0;

/// The three smallest components on 15 bits each; the two bits left say which one is missing.
fn pack(q: Quat) -> [u16; 3] {
    let q = q.normalize().to_array();
    let largest = (0..4).max_by(|&a, &b| q[a].abs().total_cmp(&q[b].abs())).unwrap_or(3);
    let sign = if q[largest] < 0.0 { -1.0 } else { 1.0 };
    let mut out = [0u16; 3];
    for (slot, i) in (0..4).filter(|&i| i != largest).enumerate() {
        out[slot] = ((q[i] * sign / HALF_SQRT * 0.5 + 0.5).clamp(0.0, 1.0) * FIFTEEN_BITS).round() as u16;
    }
    out[0] |= ((largest & 1) as u16) << 15;
    out[1] |= ((largest >> 1) as u16) << 15;
    out
}

#[inline]
fn unpack(k: [u16; 3]) -> Quat {
    const STEP: f32 = 2.0 * HALF_SQRT / FIFTEEN_BITS;
    let value = |x: u16| f32::from(x & 0x7fff) * STEP - HALF_SQRT;
    let (a, b, c) = (value(k[0]), value(k[1]), value(k[2]));
    let d = (1.0 - a * a - b * b - c * c).max(0.0).sqrt();
    match (k[0] >> 15) | ((k[1] >> 15) << 1) {
        0 => Quat::from_xyzw(d, a, b, c),
        1 => Quat::from_xyzw(a, d, b, c),
        2 => Quat::from_xyzw(a, b, d, c),
        _ => Quat::from_xyzw(a, b, c, d),
    }
}

/// The two kept samples around frame `x`, and how far between them.
#[inline]
fn around(x: f32, last: u32, stride: u8) -> (u32, f32) {
    let step = 1u32 << stride;
    let key = (x as u32).min(last.saturating_sub(1)) >> stride;
    let from = key * step;
    let to = (from + step).min(last);
    (key, (x - from as f32) / (to - from).max(1) as f32)
}

/// The largest stride that loses less than the tolerance: `error(kept before,
/// kept after, fraction, frame)`.
fn stride_of(frames: usize, tolerance: f32, error: impl Fn(usize, usize, f32, usize) -> f32) -> u8 {
    let last = frames - 1;
    let mut best = 0;
    for stride in 1..=MAX_STRIDE {
        let step = 1usize << stride;
        if step > last {
            break;
        }
        let fits = (0..frames).all(|i| {
            let from = i / step * step;
            let to = (from + step).min(last);
            i == from || i == to || error(from, to, (i - from) as f32 / (to - from) as f32, i) <= tolerance
        });
        if !fits {
            break;
        }
        best = stride as u8;
    }
    best
}

fn kept(frames: usize, stride: u8) -> impl Iterator<Item = usize> {
    let last = frames - 1;
    let step = 1usize << stride;
    (0..last).step_by(step).chain(std::iter::once(last))
}

/// For each bone, how far the farthest thing it carries is, and how large a
/// unit of its translation is, in the space of the model at rest.
pub fn reaches(skeleton: &Skeleton) -> Vec<(f32, f32)> {
    let globals = skeleton.rest_globals();
    let mut out: Vec<(f32, f32)> = skeleton
        .bones
        .iter()
        .map(|b| (MIN_REACH, b.parent.map_or(1.0, |p| globals[p].scale.abs().max_element().max(1e-6))))
        .collect();
    for bone in 0..globals.len() {
        let mut cursor = skeleton.bones[bone].parent;
        while let Some(p) = cursor {
            out[p].0 = out[p].0.max(globals[p].translation.distance(globals[bone].translation) + MIN_REACH);
            cursor = skeleton.bones[p].parent;
        }
    }
    out
}

impl ClipData {
    pub fn compress(raw: &RawClip, skeleton: &Skeleton, reaches: &[(f32, f32)], morphs: &MorphLayout) -> Self {
        let mut out = Self { duration: raw.duration, frames: raw.frames as u32, ..default() };
        for (b, (track, bone)) in raw.tracks.iter().zip(&skeleton.bones).enumerate() {
            let (reach, unit) = reaches[b];
            let bone_index = b as u16;
            if let Some(&first) = track.rotation.first() {
                let error = |a: Quat, b: Quat| angle(a, b) * reach;
                if track.rotation.iter().all(|q| error(*q, first) <= TOLERANCE) {
                    if error(first, bone.rest.rotation) > TOLERANCE * 0.1 {
                        out.rotation_at_rest.push((bone_index, first));
                    }
                } else {
                    let r = &track.rotation;
                    let stride = stride_of(raw.frames, TOLERANCE, |from, to, t, i| error(nlerp(r[from], r[to], t), r[i]));
                    out.rotations.push(Keys { bone: bone_index, stride, offset: out.data.len() as u32 });
                    out.data.extend(kept(raw.frames, stride).map(|i| pack(r[i])));
                }
            }
            // A scale moves what the bone carries, a translation the bone itself.
            for (values, rest, lever, constant, keys) in [
                (&track.translation, bone.rest.translation, unit, &mut out.translation_at_rest, &mut out.translations),
                (&track.scale, bone.rest.scale, reach, &mut out.scale_at_rest, &mut out.scales),
            ] {
                let Some(&first) = values.first() else { continue };
                let error = |a: Vec3, b: Vec3| a.distance(b) * lever;
                if values.iter().all(|v| error(*v, first) <= TOLERANCE) {
                    if error(first, rest) > TOLERANCE * 0.1 {
                        constant.push((bone_index, first));
                    }
                    continue;
                }
                let stride = stride_of(raw.frames, TOLERANCE, |from, to, t, i| error(values[from].lerp(values[to], t), values[i]));
                let min = values.iter().copied().fold(Vec3::INFINITY, Vec3::min);
                let max = values.iter().copied().fold(Vec3::NEG_INFINITY, Vec3::max);
                let range = max - min;
                keys.push(VecKeys { keys: Keys { bone: bone_index, stride, offset: out.data.len() as u32 }, min, step: range / f32::from(u16::MAX) });
                let unit = Vec3::select(range.cmpgt(Vec3::ZERO), range, Vec3::ONE);
                out.data.extend(kept(raw.frames, stride).map(|i| ((values[i] - min) / unit * f32::from(u16::MAX)).round().to_array().map(|x| x as u16)));
            }
            if track.morphs.len() == raw.frames
                && let Some(&(_, at, count)) = morphs.meshes.iter().find(|(bone, _, _)| *bone == b)
            {
                out.morphs.push(MorphKeys { at, count, values: track.morphs.iter().flat_map(|row| row.iter().copied().chain(std::iter::repeat(0.0)).take(count)).collect() });
            }
        }
        out.data.shrink_to_fit();
        out
    }

    /// The pose at time `t` (kept inside the clip). `rest` is what the clip does not animate.
    pub fn sample(&self, t: f32, rest: &Pose, out: &mut Pose) {
        out.copy_from(rest);
        let last = self.frames.saturating_sub(1);
        let x = if self.duration > 0.0 { (t / self.duration).clamp(0.0, 1.0) * last as f32 } else { 0.0 };
        let bones = &mut out.bones;
        for (bone, value) in &self.rotation_at_rest {
            bones[*bone as usize].rotation = *value;
        }
        for (bone, value) in &self.translation_at_rest {
            bones[*bone as usize].translation = *value;
        }
        for (bone, value) in &self.scale_at_rest {
            bones[*bone as usize].scale = *value;
        }
        for keys in &self.rotations {
            let (key, f) = around(x, last, keys.stride);
            let at = (keys.offset + key) as usize;
            bones[keys.bone as usize].rotation = nlerp(unpack(self.data[at]), unpack(self.data[at + 1]), f);
        }
        let vector = |v: &VecKeys| {
            let (key, f) = around(x, last, v.keys.stride);
            let at = (v.keys.offset + key) as usize;
            let read = |k: [u16; 3]| Vec3::new(f32::from(k[0]), f32::from(k[1]), f32::from(k[2]));
            v.min + read(self.data[at]).lerp(read(self.data[at + 1]), f) * v.step
        };
        for keys in &self.translations {
            bones[keys.keys.bone as usize].translation = vector(keys);
        }
        for keys in &self.scales {
            bones[keys.keys.bone as usize].scale = vector(keys);
        }
        for morph in &self.morphs {
            let (frame, f) = around(x, last, 0);
            let row = |i: usize| &morph.values[i * morph.count..(i + 1) * morph.count];
            let (a, b) = (row(frame as usize), row(frame as usize + 1));
            for (i, value) in out.morphs[morph.at..morph.at + morph.count].iter_mut().enumerate() {
                *value = a[i] + (b[i] - a[i]) * f;
            }
        }
        for curve in &self.curves {
            out.curves[curve.at] = curve.sample(t);
        }
    }

    /// Memory it takes, in bytes.
    pub fn bytes(&self) -> usize {
        use std::mem::size_of;
        size_of::<Self>()
            + self.data.len() * size_of::<[u16; 3]>()
            + self.rotations.len() * size_of::<Keys>()
            + (self.translations.len() + self.scales.len()) * size_of::<VecKeys>()
            + self.rotation_at_rest.len() * size_of::<(u16, Quat)>()
            + (self.translation_at_rest.len() + self.scale_at_rest.len()) * size_of::<(u16, Vec3)>()
            + self.morphs.iter().map(|m| m.values.len() * 4).sum::<usize>()
            + self.curves.iter().map(|c| c.keys.len() * 8).sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm() -> Skeleton {
        let at = |x: f32| Transform::from_xyz(x, 0.0, 0.0);
        Skeleton::from_bones(vec![("root".into(), None, at(0.0)), ("upper".into(), Some(0), at(0.2)), ("lower".into(), Some(1), at(0.3)), ("hand".into(), Some(2), at(0.3))])
    }

    fn rest(skeleton: &Skeleton) -> Pose {
        Pose { bones: skeleton.bones.iter().map(|b| b.rest).collect(), ..default() }
    }

    fn globals(skeleton: &Skeleton, locals: &[Transform]) -> Vec<Transform> {
        let mut out: Vec<Transform> = Vec::new();
        for (bone, local) in skeleton.bones.iter().zip(locals) {
            out.push(bone.parent.map_or(*local, |p| out[p].mul_transform(*local)));
        }
        out
    }

    #[test]
    fn a_rotation_in_six_bytes() {
        let mut worst = 0.0f32;
        for i in 0..2000 {
            let f = i as f32;
            let q = Quat::from_xyzw((f * 0.37).sin(), (f * 0.91).cos(), (f * 1.7).sin(), (f * 0.13).cos()).normalize();
            let back = unpack(pack(q));
            worst = worst.max(1.0 - q.dot(back).abs());
            assert!(back.is_normalized());
        }
        // 1 − cos(half the angle): 1e-4 rad.
        assert!(worst < 1.5e-7, "{worst}");
        for q in [Quat::IDENTITY, -Quat::IDENTITY, Quat::from_rotation_x(std::f32::consts::PI), Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2)] {
            assert!(q.dot(unpack(pack(q))).abs() > 1.0 - 1e-6, "{q}");
        }
    }

    #[test]
    fn a_compressed_clip_stays_near_the_original() {
        let skeleton = arm();
        // 1.37 s: not a whole number of frames, nor of strides.
        let mut raw = RawClip::new(1.37, 4);
        let times: Vec<f32> = (0..raw.frames).map(|i| raw.time_of(i)).collect();
        raw.tracks[0].translation = times.iter().map(|t| Vec3::new(t * 2.0, (t * 9.0).sin() * 0.05, 0.0)).collect();
        raw.tracks[1].rotation = times.iter().map(|t| Quat::from_rotation_z((t * 7.0).sin()) * Quat::from_rotation_x(t * 0.8)).collect();
        raw.tracks[2].rotation = times.iter().map(|t| Quat::from_rotation_y((t * 5.0).cos() * 0.7)).collect();
        raw.tracks[3].rotation = vec![Quat::from_rotation_z(0.3); raw.frames];
        raw.tracks[3].scale = vec![Vec3::ONE; raw.frames];
        let data = ClipData::compress(&raw, &skeleton, &reaches(&skeleton), &MorphLayout::default());
        assert!(data.scales.is_empty() && data.scale_at_rest.is_empty(), "a scale of 1 is the rest pose");
        assert_eq!(data.rotation_at_rest.len(), 1);
        assert!(data.bytes() * 3 < raw.bytes(), "{} bytes of {}", data.bytes(), raw.bytes());
        let rest = rest(&skeleton);
        let mut pose = Pose::default();
        for (frame, &t) in times.iter().enumerate() {
            data.sample(t, &rest, &mut pose);
            let original: Vec<Transform> = (0..4).map(|b| raw.local(b, rest.bones[b], frame)).collect();
            for (a, b) in globals(&skeleton, &pose.bones).iter().zip(globals(&skeleton, &original)) {
                assert!(a.translation.distance(b.translation) < 5e-4, "{t}: {} {}", a.translation, b.translation);
            }
        }
        // Outside the clip its ends hold.
        data.sample(9.0, &rest, &mut pose);
        assert!((pose.bones[0].translation.x - 2.74).abs() < 1e-3);
        data.sample(-1.0, &rest, &mut pose);
        assert!(pose.bones[0].translation.x.abs() < 1e-3);
    }

    #[test]
    fn slow_movement_takes_few_samples() {
        let skeleton = arm();
        let mut raw = RawClip::new(10.0, 4);
        raw.tracks[1].rotation = (0..raw.frames).map(|i| Quat::from_rotation_z(raw.time_of(i) * 0.02)).collect();
        let data = ClipData::compress(&raw, &skeleton, &reaches(&skeleton), &MorphLayout::default());
        assert_eq!(data.rotations[0].stride as u32, MAX_STRIDE);
        assert!(data.data.len() < 25, "{}", data.data.len());
    }

    #[test]
    fn curves_and_morphs_follow_the_time() {
        let skeleton = arm();
        let mut raw = RawClip::new(1.0, 4);
        raw.tracks[3].morphs = (0..raw.frames).map(|i| vec![raw.time_of(i), 1.0]).collect();
        let layout = MorphLayout::of([&raw].into_iter());
        assert_eq!((layout.total, layout.meshes.clone()), (2, vec![(3, 0, 2)]));
        let mut data = ClipData::compress(&raw, &skeleton, &reaches(&skeleton), &layout);
        data.curves = vec![CurveKeys { at: 1, keys: vec![(0.25, 1.0), (0.75, 3.0)] }];
        let rest = Pose { curves: vec![f32::NAN; 2], morphs: vec![0.0; 2], ..rest(&skeleton) };
        let mut pose = Pose::default();
        data.sample(0.5, &rest, &mut pose);
        assert!((pose.morphs[0] - 0.5).abs() < 1e-3 && pose.morphs[1] == 1.0);
        assert!(pose.curves[0].is_nan() && (pose.curves[1] - 2.0).abs() < 1e-5);
        data.sample(0.1, &rest, &mut pose);
        assert_eq!(pose.curves[1], 1.0, "before the first key its value holds");
        data.sample(1.0, &rest, &mut pose);
        assert_eq!(pose.curves[1], 3.0);
    }
}
