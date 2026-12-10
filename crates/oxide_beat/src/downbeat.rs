//! Which beat of the bar is the downbeat (4/4).
//!
//! Each beat of the grid gets four cues, on fixed scales:
//!
//! - the strongest low-band onset near the beat (kicks are strongest, or
//!   only present, on the first beat in many patterns);
//! - the change of loudness and
//! - the change of the low band from the bar before to the bar from here
//!   (four-beat windows: a backbeat cancels out; parts, drops and breaks
//!   start on a downbeat);
//! - harmonic change: the chroma of the four beats from here against the
//!   four beats before (chords change at bar starts).
//!
//! The three changes are squared: on the right phase a change lands whole
//! on one beat, on a wrong one it splits between two.
//!
//! The phase (0..4) whose beats score highest is the downbeat.

use oxide_protocol::track::BeatGrid;

use crate::features::Features;
use crate::{db, mean};

pub struct Downbeat {
    /// Which beat of the grid (0..beats_per_bar) is the first downbeat.
    pub index: u32,
    /// 0..1.
    pub confidence: f32,
}

/// Beat times of the grid inside the track.
pub fn beat_times(grid: &BeatGrid, duration: f64) -> Vec<f64> {
    let period = grid.seconds_per_beat();
    let mut times = Vec::new();
    let mut t = grid.first_beat;
    while t < duration {
        times.push(t);
        t += period;
    }
    times
}

/// The cues of every beat of the grid.
pub fn beat_cues(features: &Features, grid: &BeatGrid, duration: f64) -> Vec<Cues> {
    let times = beat_times(grid, duration);
    let period = grid.seconds_per_beat();
    let n = times.len();
    if n == 0 || features.is_empty() {
        return Vec::new();
    }
    let kick: Vec<f32> = times
        .iter()
        .map(|t| features.frames(t - 0.05, t + 0.07).map(|f| features.onset_low[f]).fold(0.0, f32::max))
        .collect();
    // Levels in dB, with silence at 40 dB under the loud end (a fade does
    // not count as a hundred-dB change).
    let level = |series: &[f32]| -> Vec<f32> {
        let values: Vec<f32> = times.iter().map(|t| db(mean(features.frames(*t, t + period).map(|f| series[f])))).collect();
        let floor = crate::quantile(&values, 0.95) - 40.0;
        values.into_iter().map(|v| v.max(floor)).collect()
    };
    let (loud, low) = (level(&features.power), level(&features.low));
    let chroma: Vec<[f32; 12]> = times
        .iter()
        .map(|t| {
            let mut sum = [0.0f32; 12];
            for f in features.frames(*t, t + period) {
                for (s, c) in sum.iter_mut().zip(&features.chroma[f]) {
                    *s += c;
                }
            }
            let norm = sum.iter().map(|v| v * v).sum::<f32>().sqrt();
            if norm > 1e-9 {
                for s in &mut sum {
                    *s /= norm;
                }
            }
            sum
        })
        .collect();
    let bpb = grid.beats_per_bar.max(1) as usize;
    let window_mean = |values: &[f32], a: usize, b: usize| mean(values[a.min(n)..b.min(n)].iter().copied());
    let rise = |values: &[f32]| -> Vec<f32> {
        // At the start and the end of the track the windows shrink: music
        // starting or ending on a bar line is a cue too.
        (0..n).map(|i| if i == 0 { 0.0 } else { (window_mean(values, i, i + bpb) - window_mean(values, i.saturating_sub(bpb), i)).abs() }).collect()
    };
    let sum = |a: usize, b: usize| -> [f32; 12] {
        let mut out = [0.0f32; 12];
        for c in &chroma[a.min(n)..b.min(n)] {
            for (o, v) in out.iter_mut().zip(c) {
                *o += v;
            }
        }
        out
    };
    let change: Vec<f32> = (0..n)
        .map(|i| {
            if i < bpb || i + bpb > n {
                return 0.0;
            }
            let (a, b) = (sum(i - bpb, i), sum(i, i + bpb));
            let dot: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
            let na = a.iter().map(|v| v * v).sum::<f32>().sqrt();
            let nb = b.iter().map(|v| v * v).sum::<f32>().sqrt();
            if na > 1e-9 && nb > 1e-9 { 1.0 - dot / (na * nb) } else { 0.0 }
        })
        .collect();
    let kick_mean = mean(kick.iter().copied()).max(1e-6);
    let (loud_rise, low_rise) = (rise(&loud), rise(&low));
    (0..n)
        .map(|i| Cues {
            kick: (kick[i] / kick_mean - 1.0).clamp(-1.0, 2.0),
            loud: loud_rise[i] / RISE_DB,
            low: low_rise[i] / RISE_DB,
            chord: change[i] / CHORD_CHANGE,
        })
        .collect()
}

/// The cues of one beat, on fixed scales (not z-scores: a cue that does not
/// vary, in a steady loop, must stay near zero instead of being blown up
/// into noise).
#[derive(Clone, Copy, Debug, Default)]
pub struct Cues {
    /// Low-band onset against the mean, -1..2.
    pub kick: f32,
    /// Change of loudness between the bar before and the bar from here, in
    /// units of [`RISE_DB`].
    pub loud: f32,
    pub low: f32,
    /// Chroma distance, in units of [`CHORD_CHANGE`].
    pub chord: f32,
}

/// A change of this many dB from one bar to the next counts 1.
const RISE_DB: f32 = 3.0;
/// A chroma distance (1 − cosine) of this much between two bars counts 1.
const CHORD_CHANGE: f32 = 0.2;

pub fn find(features: &Features, grid: &BeatGrid, duration: f64) -> Downbeat {
    let cues = beat_cues(features, grid, duration);
    let bpb = grid.beats_per_bar.max(1) as usize;
    if cues.len() < bpb * 2 {
        return Downbeat { index: 0, confidence: 0.0 };
    }
    let scores: Vec<f32> = phase_means(&cues, bpb).iter().map(combine).collect();
    let mut order: Vec<usize> = (0..bpb).collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]));
    let (best, second) = (scores[order[0]], scores[order[1]]);
    let confidence = if best > 0.0 { ((best - second) / best).clamp(0.0, 1.0) } else { 0.0 };
    Downbeat { index: order[0] as u32, confidence }
}

/// Per phase of the bar, the mean of every cue (structural changes squared).
pub fn phase_means(cues: &[Cues], bpb: usize) -> Vec<Cues> {
    (0..bpb)
        .map(|p| {
            let beats: Vec<&Cues> = cues.iter().skip(p).step_by(bpb).collect();
            Cues {
                kick: mean(beats.iter().map(|c| c.kick)),
                loud: mean(beats.iter().map(|c| c.loud * c.loud)),
                low: mean(beats.iter().map(|c| c.low * c.low)),
                chord: mean(beats.iter().map(|c| c.chord * c.chord)),
            }
        })
        .collect()
}

/// The score of a phase: changes of loudness and bass count one each per
/// unit squared, harmonic change three, the kick two per unit.
fn combine(c: &Cues) -> f32 {
    2.0 * c.kick + c.loud + c.low + 3.0 * c.chord
}
