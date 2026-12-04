//! Lettura e scrittura delle curve delle `AnimationClip` di Bevy: campionare
//! traslazione e rotazione di un osso (root motion, retarget, clip additive)
//! e costruire clip nuove da campioni.

use bevy::animation::animation_curves::{AnimatableCurve, AnimatedField};
use bevy::animation::{AnimationClip, AnimationTargetId, VariableCurve};
use bevy::curve::UnevenSampleAutoCurve;
use bevy::prelude::*;

type Field<T> = AnimatedField<Transform, T, fn(&mut Transform) -> &mut T>;

/// Le proprietà di `Transform` animate dalle clip glTF.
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

    /// La curva di un canale di un osso, se la clip lo anima.
    pub fn find<'a>(&self, clip: &'a AnimationClip, target: AnimationTargetId, channel: Channel) -> Option<&'a VariableCurve> {
        clip.curves_for_target(target)?.iter().find(|c| self.channel(c) == Some(channel))
    }

    pub fn translation_curve(&self, samples: Vec<(f32, Vec3)>) -> Option<VariableCurve> {
        Some(VariableCurve::new(AnimatableCurve::new(self.translation.clone(), UnevenSampleAutoCurve::new(dedup(samples)).ok()?)))
    }

    pub fn rotation_curve(&self, samples: Vec<(f32, Quat)>) -> Option<VariableCurve> {
        Some(VariableCurve::new(AnimatableCurve::new(self.rotation.clone(), UnevenSampleAutoCurve::new(dedup(samples)).ok()?)))
    }

    pub fn scale_curve(&self, samples: Vec<(f32, Vec3)>) -> Option<VariableCurve> {
        Some(VariableCurve::new(AnimatableCurve::new(self.scale.clone(), UnevenSampleAutoCurve::new(dedup(samples)).ok()?)))
    }
}

/// Una curva costante vuole almeno due campioni a tempi diversi.
fn dedup<T: Clone>(mut samples: Vec<(f32, T)>) -> Vec<(f32, T)> {
    samples.dedup_by(|b, a| (b.0 - a.0).abs() < 1e-6);
    if samples.len() == 1 {
        let (t, v) = samples[0].clone();
        samples.push((t + 1.0 / 30.0, v));
    }
    samples
}

pub fn sample_vec3(curve: &VariableCurve, t: f32) -> Option<Vec3> {
    curve.0.sample_clamped(t).downcast::<Vec3>().ok().map(|v| *v)
}

pub fn sample_quat(curve: &VariableCurve, t: f32) -> Option<Quat> {
    curve.0.sample_clamped(t).downcast::<Quat>().ok().map(|v| v.normalize())
}

/// La posa locale di un osso al tempo `t`: i canali che la clip non anima
/// restano quelli di riposo.
pub fn sample_local(fields: &TransformFields, clip: &AnimationClip, target: AnimationTargetId, rest: Transform, t: f32) -> Transform {
    let Some(curves) = clip.curves_for_target(target) else { return rest };
    let mut out = rest;
    for curve in curves {
        match fields.channel(curve) {
            Some(Channel::Translation) => out.translation = sample_vec3(curve, t).unwrap_or(out.translation),
            Some(Channel::Rotation) => out.rotation = sample_quat(curve, t).unwrap_or(out.rotation),
            Some(Channel::Scale) => out.scale = sample_vec3(curve, t).unwrap_or(out.scale),
            None => {}
        }
    }
    out
}

/// I tempi dei campioni di una clip ricampionata a `fps`, ultimo compreso.
pub fn sample_times(duration: f32, fps: f32) -> Vec<f32> {
    let frames = (duration * fps).ceil().max(1.0) as usize;
    (0..=frames).map(|i| (i as f32 / fps).min(duration)).collect()
}

/// La traccia dell'osso radice di una clip, per il root motion.
#[derive(Clone, Debug, Default)]
pub struct RootTrack {
    pub fps: f32,
    /// Posizione nello spazio del genitore dell'osso.
    pub translation: Vec<Vec3>,
    /// Rotazione intorno a Y rispetto al riposo (radianti, srotolata).
    pub yaw: Vec<f32>,
}

impl RootTrack {
    pub fn build(fields: &TransformFields, clip: &AnimationClip, target: AnimationTargetId, rest: Transform, fps: f32) -> Option<Self> {
        let curves = clip.curves_for_target(target)?;
        if !curves.iter().any(|c| matches!(fields.channel(c), Some(Channel::Translation | Channel::Rotation))) {
            return None;
        }
        let times = sample_times(clip.duration(), fps);
        let mut translation = Vec::with_capacity(times.len());
        let mut yaw = Vec::with_capacity(times.len());
        let mut previous: Option<f32> = None;
        for &t in &times {
            let local = sample_local(fields, clip, target, rest, t);
            translation.push(local.translation);
            let mut y = yaw_of(local.rotation * rest.rotation.inverse());
            // Srotolata: niente salti di 2π fra un campione e l'altro.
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
        Some(Self { fps, translation, yaw })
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

    /// Spostamento (orizzontale, nello spazio del genitore) e rotazione da `prev`
    /// a `time`, con `wraps` giri completi in mezzo.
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
        (Vec3::new(d.x, 0.0, d.z), dy)
    }

    /// Distanza orizzontale percorsa in un ciclo.
    pub fn distance(&self) -> f32 {
        let (Some(a), Some(b)) = (self.translation.first(), self.translation.last()) else { return 0.0 };
        Vec2::new(b.x - a.x, b.z - a.z).length()
    }
}

/// L'angolo intorno a Y di una rotazione (la sua parte "yaw" con la
/// decomposizione swing-twist).
pub fn yaw_of(q: Quat) -> f32 {
    let twist = Quat::from_xyzw(0.0, q.y, 0.0, q.w);
    if twist.length_squared() < 1e-12 {
        return 0.0;
    }
    let twist = twist.normalize();
    2.0 * twist.y.atan2(twist.w)
}

/// Toglie da `q` la rotazione intorno a Y rispetto a `rest` (la lascia solo
/// inclinata come nella clip).
pub fn strip_yaw(q: Quat, rest: Quat) -> Quat {
    let yaw = yaw_of(q * rest.inverse());
    (Quat::from_rotation_y(-yaw) * q).normalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traccia_e_delta_con_giro() {
        let fields = TransformFields::default();
        let target = AnimationTargetId::from_name(&Name::new("root"));
        let mut clip = AnimationClip::default();
        clip.add_variable_curve_to_target(target, fields.translation_curve(vec![(0.0, Vec3::ZERO), (1.0, Vec3::new(0.0, 0.0, 2.0))]).unwrap());
        clip.add_variable_curve_to_target(
            target,
            fields.rotation_curve(vec![(0.0, Quat::IDENTITY), (1.0, Quat::from_rotation_y(1.0))]).unwrap(),
        );
        let track = RootTrack::build(&fields, &clip, target, Transform::default(), 60.0).unwrap();
        assert!((track.distance() - 2.0).abs() < 1e-4);
        let (d, yaw) = track.delta(0.25, 0.75, 0);
        assert!((d.z - 1.0).abs() < 1e-3 && (yaw - 0.5).abs() < 1e-3, "{d} {yaw}");
        // Da 0,9 a 0,1 passando dalla fine: 0,2 di ciclo.
        let (d, _) = track.delta(0.9, 0.1, 1);
        assert!((d.z - 0.4).abs() < 1e-3, "{d}");
    }

    #[test]
    fn yaw_e_strip() {
        let rest = Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2);
        let q = Quat::from_rotation_y(0.7) * rest;
        assert!((yaw_of(q * rest.inverse()) - 0.7).abs() < 1e-5);
        assert!(strip_yaw(q, rest).angle_between(rest) < 1e-4);
    }
}
