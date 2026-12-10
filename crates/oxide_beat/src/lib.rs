//! Offline analysis of whole music tracks (`docs/live.md`, "Track analysis").
//!
//! Classic signal processing, no machine learning:
//!
//! 1. [`features`]: a short-time Fourier transform (46 ms Hann window,
//!    ~100 frames a second) gives, per frame, 40 log-spaced bands, the
//!    spectral flux (onset strength) overall and of the low bands, the power
//!    of the low (20–150 Hz), mid and high (4–16 kHz) bands, the flatness of
//!    the high band (noise risers) and a chromagram;
//! 2. [`tempo`]: the autocorrelation of the onset envelope, weighted by a
//!    log-normal tempo prior around 120 BPM and by the energy at twice the
//!    period, picks the tempo in 60–200 BPM (octave errors: half and double
//!    tempo compete through the prior and the comb);
//! 3. [`beats`]: dynamic-programming beat tracking (Ellis 2007) follows the
//!    onsets; a constant-tempo grid is fitted to the tracked beats and then
//!    refined by a fine search of tempo and phase, with a preference for a
//!    whole tempo (tracks made in a sequencer);
//! 4. [`downbeat`]: which beat of four is the first of the bar, from the
//!    kicks, the rise of loudness and of the bass, and harmonic change
//!    (chroma) at bar starts;
//! 5. [`sections`]: per-bar loudness, bass, high band, noise, onset density
//!    and timbre. A drop starts on the exact bar where the full energy and
//!    the bass come back after quieter bars; the build-up before it is the
//!    last 4, 8 or 16 bars (counted back from the drop) where the high band,
//!    the noise and the onsets rise most; quiet bars are the intro at the
//!    start (a strong novelty in energy and timbre, on the 4-bar grid, where
//!    the bass leaves starts a break), breaks between drops and the outro
//!    after the last one.
//!
//! [`sidecar`] keeps the result in `<track>.oxbeat` next to the track,
//! preserving the manual corrections.

pub mod beats;
pub mod decode;
pub mod downbeat;
pub mod features;
pub mod sections;
pub mod sidecar;
pub mod tempo;
mod fft;

use oxide_protocol::track::{BeatGrid, Detected};

pub use decode::{Audio, decode};
pub use sidecar::{Refresh, edit, refresh, waveform};

/// Analyses a decoded track.
pub fn analyze(audio: &Audio) -> Detected {
    let duration = audio.duration();
    let features = features::Features::compute(audio);
    let envelope = tempo::onset_envelope(&features.onset, features.fps);
    let estimate = tempo::estimate(&envelope, features.fps);
    let tracked = beats::track(&envelope, estimate.period, 100.0);
    let fit = beats::fit_grid(&envelope, features.fps, &tracked, estimate.bpm, duration);
    let mut grid = BeatGrid { bpm: fit.bpm, first_beat: fit.first_beat, downbeat: 0, beats_per_bar: 4 };
    let down = downbeat::find(&features, &grid, duration);
    grid.downbeat = down.index;
    let energy = sections::beat_energy(&features, &grid, duration);
    let sections = sections::find(&features, &grid, duration);
    Detected {
        grid,
        tempo_confidence: fit.confidence,
        downbeat_confidence: down.confidence,
        energy,
        sections,
    }
}

pub(crate) fn mean(values: impl IntoIterator<Item = f32>) -> f32 {
    let (sum, count) = values.into_iter().fold((0.0f64, 0usize), |(s, c), v| (s + f64::from(v), c + 1));
    if count == 0 { 0.0 } else { (sum / count as f64) as f32 }
}

/// Mean and standard deviation.
pub(crate) fn mean_std(values: &[f32]) -> (f32, f32) {
    let m = mean(values.iter().copied());
    let var = mean(values.iter().map(|v| (v - m) * (v - m)));
    (m, var.sqrt())
}

/// Each value as a z-score (0 when the values do not vary).
pub(crate) fn zscore(values: &[f32]) -> Vec<f32> {
    let (m, s) = mean_std(values);
    values.iter().map(|v| if s > 1e-9 { (v - m) / s } else { 0.0 }).collect()
}

/// The `q` quantile (0..1) of the values.
pub(crate) fn quantile(values: &[f32], q: f32) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f32> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return 0.0;
    }
    sorted.sort_by(f32::total_cmp);
    let i = ((sorted.len() - 1) as f32 * q.clamp(0.0, 1.0)).round() as usize;
    sorted[i]
}

pub(crate) fn db(power: f32) -> f32 {
    10.0 * (power.max(1e-12)).log10()
}

#[cfg(test)]
mod tests;
