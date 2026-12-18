//! The waves on the CPU: what buoyancy and gameplay ask, with the same
//! numbers the GPU draws.
//!
//! A surface is the sum of
//! - [`Modes`]: the largest modes of a [`Spectrum`], each a travelling wave
//!   `2 Re(h0 e^{i(k·x − ωt)})`. The GPU sums every mode of each cascade with
//!   an FFT; here only the largest ones count, which are the waves a boat
//!   feels. The small ones are detail in the normals.
//! - [`Gerstner`] waves, written by hand (lakes, stylised water, low
//!   scalability). The GPU sums the same list in the vertex shader.
//!
//! Both move the water sideways too (sharp crests, flat troughs), so the
//! height over a point is found by walking back from the point to the water
//! that ends up over it ([`WaveField::sample`]).

use crate::spectrum::Spectrum;
use crate::{GRAVITY, WaterSample};
use glam::{Mat2, Vec2, Vec3};
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

/// A Gerstner wave.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Gerstner {
    /// Where it goes, degrees from +X towards +Y.
    pub direction: f32,
    /// Crest to crest, metres.
    pub length: f32,
    /// Height from trough to crest, metres.
    pub height: f32,
    /// 0 round, 1 as sharp as it gets without loops.
    pub sharpness: f32,
    /// Shift along the wave, 0–1 of a length.
    pub phase: f32,
}

impl Default for Gerstner {
    fn default() -> Self {
        Self { direction: 0.0, length: 12.0, height: 0.3, sharpness: 0.5, phase: 0.0 }
    }
}

/// The largest modes of a spectrum.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Modes {
    /// Wave number, rad/m.
    pub k: Vec<Vec2>,
    /// `h0(k)`, re and im.
    pub h0: Vec<Vec2>,
    /// Angular frequency, rad/s.
    pub omega: Vec<f32>,
}

impl Modes {
    /// The `count` modes of `spectrum` with the most energy.
    pub fn largest(spectrum: &Spectrum, count: usize) -> Self {
        let mut all: Vec<(f32, Vec2, Vec2, f32)> = Vec::new();
        for cascade in &spectrum.cascades {
            let n = cascade.cascade.size as i32;
            let dk = TAU / cascade.cascade.length;
            for y in 0..n {
                for x in 0..n {
                    let i = (y * n + x) as usize;
                    let [re, im, _, _] = cascade.h0[i];
                    let energy = re * re + im * im;
                    if energy > 0.0 {
                        let k = Vec2::new((x - n / 2) as f32, (y - n / 2) as f32) * dk;
                        all.push((energy, k, Vec2::new(re, im), cascade.omega[i]));
                    }
                }
            }
        }
        // Stable order: the same modes on every machine, ties broken by k.
        all.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.x.total_cmp(&b.1.x)).then(a.1.y.total_cmp(&b.1.y)));
        all.truncate(count);
        Self {
            k: all.iter().map(|m| m.1).collect(),
            h0: all.iter().map(|m| m.2).collect(),
            omega: all.iter().map(|m| m.3).collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.k.len()
    }

    pub fn is_empty(&self) -> bool {
        self.k.is_empty()
    }
}

/// What the waves do at a point of the undisplaced water.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Displacement {
    /// Where the water moves: sideways (x, y) and up (z).
    pub offset: Vec3,
    /// Slope of the height along x and y, before the sideways motion.
    pub slope: Vec2,
    /// Velocity of the water.
    pub velocity: Vec3,
    /// How the sideways motion changes across the water: d(offset.xy)/d(at).
    /// Where `I + jacobian` has a small determinant the water folds over a
    /// crest (foam).
    pub jacobian: Mat2,
}

/// The waves of a body: modes and Gerstner waves, with their choppiness.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WaveField {
    pub modes: Modes,
    pub gerstner: Vec<Gerstner>,
    /// Sideways motion of the spectrum's modes (0 none).
    pub choppiness: f32,
    /// Multiplies everything (zones, depth fading).
    pub scale: f32,
}

impl WaveField {
    pub fn new(modes: Modes, gerstner: Vec<Gerstner>, choppiness: f32) -> Self {
        Self { modes, gerstner, choppiness, scale: 1.0 }
    }

    /// The displacement of the water that is at rest at `at`, at time `time`
    /// (seconds of the level).
    pub fn displacement(&self, at: Vec2, time: f32) -> Displacement {
        self.displacement_scaled(at, time, 1.0)
    }

    /// As [`Self::displacement`], with every wave times `scale` (zones,
    /// shallow water) on top of [`Self::scale`].
    pub fn displacement_scaled(&self, at: Vec2, time: f32, scale: f32) -> Displacement {
        // Not `default()`: glam's default matrix is the identity.
        let mut out = Displacement { jacobian: Mat2::ZERO, ..Displacement::default() };
        for i in 0..self.modes.len() {
            let k = self.modes.k[i];
            let h0 = self.modes.h0[i];
            let omega = self.modes.omega[i];
            let theta = k.dot(at) - omega * time;
            let (sin, cos) = theta.sin_cos();
            // h0 e^{iθ} = (a cos − b sin) + i (a sin + b cos)
            let re = 2.0 * (h0.x * cos - h0.y * sin);
            let im = 2.0 * (h0.x * sin + h0.y * cos);
            let length = k.length().max(1e-6);
            let dir = k / length;
            out.offset.z += re;
            let side = -self.choppiness * dir * im;
            out.offset.x += side.x;
            out.offset.y += side.y;
            out.jacobian += Mat2::from_cols(dir * k.x, dir * k.y) * (-self.choppiness * re);
            out.slope += -k * im;
            // d/dt: height ω·im, sideways −λ k̂ (−ω re).
            out.velocity.z += omega * im;
            let side_velocity = self.choppiness * dir * omega * re;
            out.velocity.x += side_velocity.x;
            out.velocity.y += side_velocity.y;
        }
        for wave in &self.gerstner {
            let length = wave.length.max(0.01);
            let k = TAU / length;
            let omega = (GRAVITY * k).sqrt();
            let amplitude = wave.height * 0.5;
            let dir = Vec2::from_angle(wave.direction.to_radians());
            // Sharpness 1: crests just touch (Q k A = 1).
            let q = wave.sharpness.clamp(0.0, 1.0) / (k * amplitude).max(1e-6);
            let theta = k * dir.dot(at) - omega * time + wave.phase * TAU;
            let (sin, cos) = theta.sin_cos();
            out.offset.z += amplitude * cos;
            let side = -dir * q * amplitude * sin;
            out.offset.x += side.x;
            out.offset.y += side.y;
            out.jacobian += Mat2::from_cols(dir * dir.x, dir * dir.y) * (-q * amplitude * k * cos);
            out.slope += -dir * k * amplitude * sin;
            out.velocity.z += amplitude * omega * sin;
            let side_velocity = dir * q * amplitude * omega * cos;
            out.velocity.x += side_velocity.x;
            out.velocity.y += side_velocity.y;
        }
        let scale = self.scale * scale;
        out.offset *= scale;
        out.jacobian *= scale;
        out.slope *= scale;
        out.velocity *= scale;
        out
    }

    /// The water over `at` (world ground position), with the surface at rest
    /// at `level`. Walks back from `at` to the water that the waves carry
    /// over it.
    pub fn sample(&self, at: Vec2, level: f32, time: f32) -> WaterSample {
        self.sample_scaled(at, level, time, 1.0)
    }

    /// As [`Self::sample`], with every wave times `scale`.
    pub fn sample_scaled(&self, at: Vec2, level: f32, time: f32, scale: f32) -> WaterSample {
        let mut rest = at;
        let mut d = self.displacement_scaled(rest, time, scale);
        // Newton: the sideways motion is known with its derivative.
        for _ in 0..6 {
            let landed = rest + d.offset.truncate();
            let error = at - landed;
            if error.length_squared() < 1e-8 {
                break;
            }
            let j = Mat2::IDENTITY + d.jacobian;
            rest += if j.determinant() > 0.2 { j.inverse() * error } else { error };
            d = self.displacement_scaled(rest, time, scale);
        }
        let normal = Vec3::new(-d.slope.x, -d.slope.y, 1.0).normalize();
        WaterSample { height: level + d.offset.z, normal, velocity: d.velocity, depth: None, deterministic: true }
    }

    /// The highest the waves can reach above the level, metres (for culling
    /// and for buoyancy to know when a body is surely dry).
    pub fn max_height(&self) -> f32 {
        let modes: f32 = self.modes.h0.iter().map(|h| 2.0 * h.length()).sum();
        let gerstner: f32 = self.gerstner.iter().map(|w| w.height * 0.5).sum();
        (modes + gerstner) * self.scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::{CASCADES, WaveSettings};

    fn field() -> WaveField {
        let settings = WaveSettings::default();
        let spectrum = Spectrum::new(settings, &CASCADES);
        WaveField::new(Modes::largest(&spectrum, 256), vec![], settings.choppiness)
    }

    #[test]
    fn a_gerstner_wave_has_its_height_and_moves() {
        let field = WaveField::new(Modes::default(), vec![Gerstner { height: 2.0, sharpness: 0.0, ..Default::default() }], 0.0);
        let crest = field.sample(Vec2::ZERO, 10.0, 0.0);
        assert!((crest.height - 11.0).abs() < 1e-4, "{}", crest.height);
        let trough = field.sample(Vec2::new(6.0, 0.0), 10.0, 0.0);
        assert!((trough.height - 9.0).abs() < 1e-4, "{}", trough.height);
        // A quarter of a period later the crest has moved forward by a
        // quarter of a length.
        let period = TAU / (GRAVITY * TAU / 12.0).sqrt();
        let later = field.sample(Vec2::new(3.0, 0.0), 10.0, period * 0.25);
        assert!((later.height - 11.0).abs() < 1e-3, "{}", later.height);
    }

    #[test]
    fn sharp_waves_keep_their_height_where_asked() {
        // With sideways motion the height over a point is still found.
        let field = WaveField::new(Modes::default(), vec![Gerstner { height: 1.0, sharpness: 0.8, ..Default::default() }], 0.0);
        for i in 0..24 {
            let at = Vec2::new(i as f32 * 0.5, 0.0);
            let sample = field.sample(at, 0.0, 1.3);
            // Check: some water point lands on `at` with this height.
            let mut rest = at;
            for _ in 0..200 {
                let d = field.displacement(rest, 1.3);
                rest += at - (rest + d.offset.truncate());
            }
            let d = field.displacement(rest, 1.3);
            assert!((d.offset.z - sample.height).abs() < 0.02, "{at} {} {}", d.offset.z, sample.height);
        }
    }

    #[test]
    fn the_spectrum_makes_a_sea_of_the_right_size() {
        let field = field();
        let settings = WaveSettings::default();
        // The standard deviation of the height is Hs/4; the largest modes
        // carry most of it.
        let heights: Vec<f32> = (0..400).map(|i| field.sample(Vec2::new(i as f32 * 7.3, i as f32 * 3.1), 0.0, i as f32 * 0.37).height).collect();
        let mean = heights.iter().sum::<f32>() / heights.len() as f32;
        let sd = (heights.iter().map(|h| (h - mean).powi(2)).sum::<f32>() / heights.len() as f32).sqrt();
        let expected = settings.significant_height() / 4.0;
        assert!(sd > expected * 0.5 && sd < expected * 1.3, "{sd} {expected}");
        assert!(field.max_height() > 3.0 * sd);
    }

    #[test]
    fn normals_and_velocity_agree_with_the_heights() {
        let field = field();
        let (at, t, e) = (Vec2::new(12.0, -4.0), 3.0, 0.01);
        let h = |p: Vec2, t: f32| field.displacement(p, t).offset.z;
        let d = field.displacement(at, t);
        let slope_x = (h(at + Vec2::X * e, t) - h(at - Vec2::X * e, t)) / (2.0 * e);
        let rise = (h(at, t + e) - h(at, t - e)) / (2.0 * e);
        assert!((d.slope.x - slope_x).abs() < 1e-2, "{} {slope_x}", d.slope.x);
        assert!((d.velocity.z - rise).abs() < 1e-2, "{} {rise}", d.velocity.z);
    }

    #[test]
    fn modes_are_the_same_everywhere() {
        let a = field();
        let b = field();
        assert_eq!(a, b);
        assert_eq!(a.sample(Vec2::new(3.0, 4.0), 0.0, 5.0), b.sample(Vec2::new(3.0, 4.0), 0.0, 5.0));
    }
}
