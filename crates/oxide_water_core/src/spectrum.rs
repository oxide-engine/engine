//! Waves as a spectrum: how much energy the sea has at each wavelength and
//! direction, from parameters an artist understands (wind, fetch, swell,
//! depth). From the spectrum come the initial amplitudes of each cascade,
//! which the GPU animates with an FFT and the CPU sums at a point
//! ([`crate::waves::Modes`]).
//!
//! The model: a JONSWAP spectrum for the wind sea, a Pierson-Moskowitz one
//! for the swell, the TMA factor for finite depth, a cos-2s spreading around
//! the direction of each (Tessendorf 2001; Horvath 2015).
//!
//! Directions are angles in degrees on the ground plane, from +X towards +Y,
//! and say where the waves **go**.

use crate::GRAVITY;
use glam::Vec2;
use serde::{Deserialize, Serialize};
use std::f32::consts::{PI, TAU};

/// The parameters of the waves of a body. Changing one makes a new
/// [`Spectrum`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WaveSettings {
    /// Wind speed 10 m over the water, m/s: 3 is a ripple, 10 a fresh
    /// breeze, 20 a gale.
    pub wind_speed: f32,
    /// Where the wind blows to, degrees.
    pub wind_direction: f32,
    /// How far the wind has blown over open water, km: a lake is 1–5, the
    /// open sea hundreds. Short fetch, short waves.
    pub fetch: f32,
    /// How spread the directions are: 0 waves line up with the wind, 1 a
    /// confused sea.
    pub spread: f32,
    /// Height of the swell (waves from a far storm), metres; 0 none.
    pub swell_height: f32,
    /// Where the swell goes, degrees.
    pub swell_direction: f32,
    /// Length of the swell waves, metres (crest to crest).
    pub swell_length: f32,
    /// Sharp crests and flat troughs: 0 round waves, 1 choppy. Moves the
    /// water sideways, not up.
    pub choppiness: f32,
    /// Depth of the water for the shape of the waves, metres: shallow water
    /// has slower, steeper waves. 1000 is the open sea.
    pub depth: f32,
    /// Waves shorter than this fade, metres.
    pub smallest_wave: f32,
    /// Multiplies the height of every wave.
    pub scale: f32,
    /// The same seed gives the same sea on every machine.
    pub seed: u32,
}

impl Default for WaveSettings {
    fn default() -> Self {
        Self {
            wind_speed: 9.0,
            wind_direction: 0.0,
            fetch: 300.0,
            spread: 0.3,
            swell_height: 0.6,
            swell_direction: 20.0,
            swell_length: 80.0,
            choppiness: 0.8,
            depth: 1000.0,
            smallest_wave: 0.02,
            scale: 1.0,
            seed: 1,
        }
    }
}

/// One tile of the spectrum: the waves of a band of lengths, repeated every
/// `length` metres.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cascade {
    /// Side of the tile, metres.
    pub length: f32,
    /// Samples per side (a power of two: the FFT).
    pub size: u32,
}

/// The tiles of the ocean: lengths that do not divide each other, so the
/// repetition does not show.
pub const CASCADES: [Cascade; 4] = [
    Cascade { length: 250.0, size: 256 },
    Cascade { length: 63.0, size: 256 },
    Cascade { length: 17.0, size: 256 },
    Cascade { length: 4.7, size: 256 },
];

/// The initial amplitudes of a cascade.
#[derive(Clone, Debug, PartialEq)]
pub struct CascadeSpectrum {
    pub cascade: Cascade,
    /// The wave numbers this cascade keeps, rad/m: `[min, max)`. Each
    /// wavelength belongs to one cascade only.
    pub band: (f32, f32),
    /// Per sample, row by row: `h0(k)` (re, im) and `conj(h0(-k))` (re, im).
    /// Sample `(x, y)` is the wave number `2π (x - size/2, y - size/2) / length`.
    pub h0: Vec<[f32; 4]>,
    /// The angular frequency of each sample, rad/s.
    pub omega: Vec<f32>,
}

/// The spectrum of a body: every cascade, ready for the GPU and the CPU.
#[derive(Clone, Debug, PartialEq)]
pub struct Spectrum {
    pub settings: WaveSettings,
    pub cascades: Vec<CascadeSpectrum>,
}

/// The angular frequency of waves of wave number `k` in water `depth` deep.
pub fn dispersion(k: f32, depth: f32) -> f32 {
    (GRAVITY * k * (k * depth).min(20.0).tanh()).sqrt()
}

/// d(omega)/dk.
fn dispersion_slope(k: f32, depth: f32) -> f32 {
    let kh = (k * depth).min(20.0);
    let omega = dispersion(k, depth).max(1e-6);
    let sech = 1.0 / kh.cosh();
    GRAVITY * (kh.tanh() + kh * sech * sech) / (2.0 * omega)
}

/// JONSWAP: the energy of the wind sea at angular frequency `omega`.
fn jonswap(omega: f32, wind: f32, fetch_m: f32) -> f32 {
    let (alpha, peak) = wind_sea(wind, fetch_m);
    pierson(omega, alpha, peak) * peak_enhancement(omega, peak)
}

/// Energy scale and peak frequency of the wind sea. A long fetch cannot make
/// the sea grow past fully developed (Pierson-Moskowitz).
fn wind_sea(wind: f32, fetch_m: f32) -> (f32, f32) {
    let g = GRAVITY;
    let wind = wind.max(0.1);
    let fetch = fetch_m.max(100.0);
    let peak = 22.0 * (g * g / (wind * fetch)).cbrt();
    let developed = 0.877 * g / wind;
    if peak <= developed {
        (0.0081, developed)
    } else {
        (0.076 * (wind * wind / (fetch * g)).powf(0.22), peak)
    }
}

/// Pierson-Moskowitz shape with energy scale `alpha` and peak `peak`.
fn pierson(omega: f32, alpha: f32, peak: f32) -> f32 {
    if omega <= 1e-4 {
        return 0.0;
    }
    let g = GRAVITY;
    alpha * g * g / omega.powi(5) * (-1.25 * (peak / omega).powi(4)).exp()
}

fn peak_enhancement(omega: f32, peak: f32) -> f32 {
    let sigma = if omega <= peak { 0.07 } else { 0.09 };
    let r = (-(omega - peak).powi(2) / (2.0 * sigma * sigma * peak * peak)).exp();
    3.3f32.powf(r)
}

/// The peak angular frequency of the wind sea.
fn wind_peak(wind: f32, fetch_m: f32) -> f32 {
    wind_sea(wind, fetch_m).1
}

/// TMA: how much of the deep water energy shallow water keeps.
fn depth_factor(omega: f32, depth: f32) -> f32 {
    let wh = omega * (depth / GRAVITY).sqrt();
    if wh <= 1.0 {
        0.5 * wh * wh
    } else if wh < 2.0 {
        1.0 - 0.5 * (2.0 - wh).powi(2)
    } else {
        1.0
    }
}

/// ln Γ(x), Lanczos, for x > 0.
fn ln_gamma(x: f32) -> f32 {
    const G: [f64; 9] = [
        0.999_999_999_999_809_9,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    let x = f64::from(x) - 1.0;
    let mut a = G[0];
    let t = x + 7.5;
    for (i, g) in G.iter().enumerate().skip(1) {
        a += g / (x + i as f64);
    }
    (0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + a.ln()) as f32
}

/// cos-2s spreading around the main direction, normalised over the circle.
fn spreading(angle: f32, s: f32) -> f32 {
    let s = s.clamp(0.1, 200.0);
    // ∫ cos^{2s}(θ/2) dθ over the circle = 2√π Γ(s+½)/Γ(s+1).
    let norm = 2.0 * PI.sqrt() * (ln_gamma(s + 0.5) - ln_gamma(s + 1.0)).exp();
    (angle * 0.5).cos().abs().powf(2.0 * s) / norm
}

/// How narrow the wind sea is at `omega` (Mitsuyasu), widened by `spread`.
fn wind_spreading_exponent(omega: f32, peak: f32, wind: f32, spread: f32) -> f32 {
    let sp = 11.5 * (peak * wind.max(0.1) / GRAVITY).powf(-2.5);
    let s = if omega <= peak { sp * (omega / peak).powi(5) } else { sp * (omega / peak).powf(-2.5) };
    let spread = spread.clamp(0.0, 1.0);
    // 0: as nature; 1: almost every direction.
    s * (1.0 - spread).powi(2) + 0.5
}

/// The angle between two directions, -π..π.
fn angle_between(a: f32, b: f32) -> f32 {
    (a - b + PI).rem_euclid(TAU) - PI
}

/// A deterministic standard normal number for a seed and a sample.
fn gaussian(seed: u32, cascade: u32, x: i32, y: i32) -> (f32, f32) {
    let mut state = (u64::from(seed) << 32) ^ (u64::from(cascade) << 48) ^ ((x as u32 as u64) << 16) ^ (y as u32 as u64).rotate_left(40);
    let mut next = || {
        // splitmix64
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        ((z >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    };
    let (u1, u2) = (next(), next());
    let radius = (-2.0 * u1.ln()).sqrt();
    (radius * (TAU * u2).cos(), radius * (TAU * u2).sin())
}

impl WaveSettings {
    /// The energy per unit area of wave number `k` (2D, rad/m), the wind sea
    /// and the swell together.
    pub fn energy(&self, k: Vec2) -> f32 {
        let length = k.length();
        if length < 1e-5 {
            return 0.0;
        }
        let depth = self.depth.max(0.5);
        let omega = dispersion(length, depth);
        let slope = dispersion_slope(length, depth);
        let angle = k.y.atan2(k.x);
        let fetch = self.fetch.max(0.1) * 1000.0;

        let peak = wind_peak(self.wind_speed, fetch);
        let wind_sea = jonswap(omega, self.wind_speed, fetch)
            * spreading(angle_between(angle, self.wind_direction.to_radians()), wind_spreading_exponent(omega, peak, self.wind_speed, self.spread));

        let swell = if self.swell_height > 0.0 && self.swell_length > 0.5 {
            let swell_peak = (TAU * GRAVITY / self.swell_length).sqrt();
            // Pierson-Moskowitz with the energy that gives the height: Hs = 4√m0,
            // m0 = α g² / (5 ωp⁴).
            let alpha = (self.swell_height / 4.0).powi(2) * 5.0 * swell_peak.powi(4) / (GRAVITY * GRAVITY);
            pierson(omega, alpha, swell_peak) * spreading(angle_between(angle, self.swell_direction.to_radians()), 40.0 + 40.0 * (1.0 - self.spread))
        } else {
            0.0
        };

        let damping = (-(length * self.smallest_wave.max(0.0)).powi(2)).exp();
        (wind_sea + swell) * depth_factor(omega, depth) * slope / length * damping * self.scale.max(0.0).powi(2)
    }

    /// The significant height of the sea these settings make (the mean of the
    /// highest third of the waves), metres.
    pub fn significant_height(&self) -> f32 {
        // m0 = ∫ E(k) dk, on a polar grid.
        let (steps_k, steps_a) = (400, 72);
        let (k_min, k_max) = (0.001f32, 60.0f32);
        let mut m0 = 0.0;
        for i in 0..steps_k {
            // Log spacing: most of the energy is at small k.
            let t0 = i as f32 / steps_k as f32;
            let t1 = (i + 1) as f32 / steps_k as f32;
            let (k0, k1) = (k_min * (k_max / k_min).powf(t0), k_min * (k_max / k_min).powf(t1));
            let k = 0.5 * (k0 + k1);
            for j in 0..steps_a {
                let angle = (j as f32 + 0.5) / steps_a as f32 * TAU;
                m0 += self.energy(Vec2::from_angle(angle) * k) * k * (k1 - k0) * (TAU / steps_a as f32);
            }
        }
        4.0 * m0.max(0.0).sqrt()
    }
}

impl Spectrum {
    /// The spectrum of `settings` over `cascades`.
    pub fn new(settings: WaveSettings, cascades: &[Cascade]) -> Self {
        let bands: Vec<(f32, f32)> = (0..cascades.len())
            .map(|i| {
                let low = if i == 0 { 0.0 } else { 6.0 * TAU / cascades[i].length };
                let high = cascades.get(i + 1).map_or(f32::INFINITY, |next| 6.0 * TAU / next.length);
                (low, high)
            })
            .collect();
        let cascades = cascades.iter().zip(bands).enumerate().map(|(index, (cascade, band))| cascade_spectrum(&settings, index as u32, *cascade, band)).collect();
        Self { settings, cascades }
    }
}

fn cascade_spectrum(settings: &WaveSettings, index: u32, cascade: Cascade, band: (f32, f32)) -> CascadeSpectrum {
    let n = cascade.size as i32;
    let dk = TAU / cascade.length;
    let depth = settings.depth.max(0.5);
    let amplitude = |mx: i32, my: i32| -> (f32, f32) {
        let k = Vec2::new(mx as f32, my as f32) * dk;
        let length = k.length();
        if length < band.0 || length >= band.1 || length < 1e-5 {
            return (0.0, 0.0);
        }
        // E(k) Δk² is the variance of the wave the mode makes, 2 Re(h0 e^{iθ}):
        // so E|h0|² = E Δk² / 2, split between the real and imaginary parts.
        let a = (settings.energy(k) * dk * dk).max(0.0).sqrt() * 0.5;
        let (re, im) = gaussian(settings.seed, index, mx, my);
        (re * a, im * a)
    };
    let mut h0 = Vec::with_capacity((n * n) as usize);
    let mut omega = Vec::with_capacity((n * n) as usize);
    for y in 0..n {
        for x in 0..n {
            let (mx, my) = (x - n / 2, y - n / 2);
            let here = amplitude(mx, my);
            let mirror = amplitude(-mx, -my);
            h0.push([here.0, here.1, mirror.0, -mirror.1]);
            omega.push(dispersion((Vec2::new(mx as f32, my as f32) * dk).length(), depth));
        }
    }
    CascadeSpectrum { cascade, band, h0, omega }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stronger_wind_makes_higher_waves() {
        let calm = WaveSettings { wind_speed: 4.0, swell_height: 0.0, ..Default::default() };
        let gale = WaveSettings { wind_speed: 18.0, swell_height: 0.0, ..Default::default() };
        let (calm, gale) = (calm.significant_height(), gale.significant_height());
        assert!(gale > calm * 4.0, "{calm} {gale}");
        // A fresh breeze over open sea: about a metre or two, not ten.
        let breeze = WaveSettings { wind_speed: 10.0, fetch: 500.0, swell_height: 0.0, ..Default::default() };
        let height = breeze.significant_height();
        assert!((0.8..4.0).contains(&height), "{height}");
    }

    #[test]
    fn the_swell_gets_the_height_asked() {
        let swell = WaveSettings { wind_speed: 0.1, swell_height: 2.0, swell_length: 120.0, ..Default::default() };
        let height = swell.significant_height();
        assert!((1.6..2.4).contains(&height), "{height}");
    }

    #[test]
    fn short_fetch_shortens_the_waves() {
        let lake = WaveSettings { fetch: 2.0, swell_height: 0.0, ..Default::default() };
        let sea = WaveSettings { fetch: 500.0, swell_height: 0.0, ..Default::default() };
        assert!(lake.significant_height() < sea.significant_height() * 0.5);
    }

    #[test]
    fn waves_go_with_the_wind() {
        let settings = WaveSettings { wind_direction: 90.0, swell_height: 0.0, spread: 0.0, ..Default::default() };
        let along = settings.energy(Vec2::new(0.0, 0.1));
        let across = settings.energy(Vec2::new(0.1, 0.0));
        let against = settings.energy(Vec2::new(0.0, -0.1));
        assert!(along > across * 5.0 && along > against * 5.0, "{along} {across} {against}");
    }

    #[test]
    fn the_same_seed_gives_the_same_sea() {
        let cascades = [Cascade { length: 50.0, size: 16 }];
        let a = Spectrum::new(WaveSettings::default(), &cascades);
        let b = Spectrum::new(WaveSettings::default(), &cascades);
        assert_eq!(a, b);
        let c = Spectrum::new(WaveSettings { seed: 2, ..Default::default() }, &cascades);
        assert_ne!(a, c);
    }

    #[test]
    fn each_wavelength_belongs_to_one_cascade() {
        let spectrum = Spectrum::new(WaveSettings::default(), &CASCADES);
        for pair in spectrum.cascades.windows(2) {
            assert_eq!(pair[0].band.1, pair[1].band.0);
        }
        // The mirror of a sample is the conjugate of the mirrored sample.
        let c = &spectrum.cascades[1];
        let n = c.cascade.size as usize;
        let (x, y) = (n / 2 + 3, n / 2 - 5);
        let (mx, my) = (n - x, n - y);
        let here = c.h0[y * n + x];
        let mirror = c.h0[my * n + mx];
        assert_eq!(here[2], mirror[0]);
        assert_eq!(here[3], -mirror[1]);
    }

    #[test]
    fn gamma_is_right() {
        assert!((ln_gamma(5.0) - 24f32.ln()).abs() < 1e-4);
        assert!((ln_gamma(0.5) - PI.sqrt().ln()).abs() < 1e-4);
        // A spreading integrates to one over the circle.
        let total: f32 = (0..3600).map(|i| spreading((i as f32 + 0.5) / 3600.0 * TAU - PI, 8.0) * TAU / 3600.0).sum();
        assert!((total - 1.0).abs() < 1e-3, "{total}");
    }
}
