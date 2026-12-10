//! Beat tracking by dynamic programming (Ellis, "Beat Tracking by Dynamic
//! Programming", 2007) and a constant-tempo grid fitted to it.

use crate::tempo::sample;

/// Frames of the tracked beats.
///
/// Every frame gets the best cumulative score of a chain of beats ending
/// there: its own onset strength plus the best predecessor between half and
/// twice the period back, penalised by how far the interval is from the
/// period (`tightness` · log² of the ratio). The chain is read back from the
/// last strong frame.
pub fn track(envelope: &[f32], period: f64, tightness: f64) -> Vec<usize> {
    let n = envelope.len();
    if n == 0 || period < 2.0 {
        return Vec::new();
    }
    // A slightly smoothed envelope: a beat a frame early still scores.
    let width = (period / 16.0).max(1.0);
    let radius = (width * 2.0).ceil() as isize;
    let kernel: Vec<f64> = (-radius..=radius).map(|i| (-0.5 * (i as f64 / width).powi(2)).exp()).collect();
    let local: Vec<f64> = (0..n as isize)
        .map(|i| {
            kernel
                .iter()
                .enumerate()
                .map(|(k, w)| {
                    let j = i + k as isize - radius;
                    if j >= 0 && (j as usize) < n { w * f64::from(envelope[j as usize]) } else { 0.0 }
                })
                .sum()
        })
        .collect();
    let mut score = vec![0.0f64; n];
    let mut back = vec![usize::MAX; n];
    let (near, far) = ((period / 2.0).round() as usize, (period * 2.0).round() as usize);
    for t in 0..n {
        let mut best = f64::NEG_INFINITY;
        let mut from = usize::MAX;
        if t >= near {
            for prev in t.saturating_sub(far)..=t - near {
                let ratio = (t - prev) as f64 / period;
                let value = score[prev] - tightness * ratio.ln().powi(2);
                if value > best {
                    best = value;
                    from = prev;
                }
            }
        }
        if from != usize::MAX && best > 0.0 {
            score[t] = local[t] + best;
            back[t] = from;
        } else {
            score[t] = local[t];
        }
    }
    // The last beat: the last local maximum of the score above half the
    // median of the local maxima.
    let maxima: Vec<usize> = (1..n.saturating_sub(1)).filter(|&t| score[t] > score[t - 1] && score[t] >= score[t + 1]).collect();
    let values: Vec<f32> = maxima.iter().map(|&t| score[t] as f32).collect();
    let median = crate::quantile(&values, 0.5) as f64;
    let Some(&last) = maxima.iter().rev().find(|&&t| score[t] >= 0.5 * median) else { return Vec::new() };
    let mut beats = vec![last];
    let mut t = last;
    while back[t] != usize::MAX {
        t = back[t];
        beats.push(t);
    }
    beats.reverse();
    beats
}

/// A first beat this close before the start of the track stays the first
/// beat (a slightly negative time) rather than moving one beat later.
const FIRST_BEAT_SLACK: f64 = 0.015;

/// A constant-tempo grid.
#[derive(Clone, Copy, Debug)]
pub struct GridFit {
    pub bpm: f64,
    /// Seconds of the first beat, `-0.015 <= first_beat < one beat`.
    pub first_beat: f64,
    /// 0..1.
    pub confidence: f32,
}

/// Mean onset strength on the grid (interpolated between frames).
fn grid_score(envelope: &[f64], fps: f64, bpm: f64, phase: f64, duration: f64) -> f64 {
    let period = 60.0 / bpm;
    let mut t = phase;
    let (mut sum, mut count) = (0.0, 0);
    while t < duration {
        sum += sample(envelope, t * fps);
        count += 1;
        t += period;
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

/// The best phase for a tempo, and its score.
fn best_phase(envelope: &[f64], fps: f64, bpm: f64, duration: f64) -> (f64, f64) {
    let period = 60.0 / bpm;
    let step = 0.5 / fps;
    let mut best = (f64::NEG_INFINITY, 0.0);
    let mut phase = 0.0;
    while phase < period {
        let score = grid_score(envelope, fps, bpm, phase, duration);
        if score > best.0 {
            best = (score, phase);
        }
        phase += step;
    }
    // Then finer, around the best.
    let center = best.1;
    let mut phase = center - step;
    while phase <= center + step {
        let score = grid_score(envelope, fps, bpm, phase.rem_euclid(period), duration);
        if score > best.0 {
            best = (score, phase.rem_euclid(period));
        }
        phase += step / 10.0;
    }
    (best.1, best.0)
}

/// Fits a constant tempo and phase: a least-squares line through the
/// tracked beats, then a fine search of tempo (±0.6 BPM, 0.01 steps) and
/// phase (half-frame steps) for the grid that lands on the strongest
/// onsets. A whole (or half) tempo within 0.05 BPM wins if it scores
/// within 2 %: tracks made in a sequencer have one.
pub fn fit_grid(envelope: &[f32], fps: f64, beats: &[usize], estimate_bpm: f64, duration: f64) -> GridFit {
    let smooth: Vec<f64> = {
        // Light smoothing (3 frames) so the phase search is not too spiky.
        let e: Vec<f64> = envelope.iter().map(|v| f64::from(*v)).collect();
        (0..e.len())
            .map(|i| {
                let a = if i > 0 { e[i - 1] } else { e[i] };
                let c = if i + 1 < e.len() { e[i + 1] } else { e[i] };
                0.25 * a + 0.5 * e[i] + 0.25 * c
            })
            .collect()
    };
    let mut bpm = estimate_bpm;
    if beats.len() >= 8 {
        // Least squares of beat time against beat number, in the middle 80 %.
        let skip = beats.len() / 10;
        let used = &beats[skip..beats.len() - skip];
        let n = used.len() as f64;
        let xs: Vec<f64> = (0..used.len()).map(|i| i as f64).collect();
        let ys: Vec<f64> = used.iter().map(|&f| f as f64 / fps).collect();
        let (mx, my) = (xs.iter().sum::<f64>() / n, ys.iter().sum::<f64>() / n);
        let sxy: f64 = xs.iter().zip(&ys).map(|(x, y)| (x - mx) * (y - my)).sum();
        let sxx: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
        if sxx > 0.0 && sxy > 0.0 {
            let fitted = 60.0 / (sxy / sxx);
            // The tracker follows the estimated period; keep its octave.
            if (fitted / estimate_bpm - 1.0).abs() < 0.1 {
                bpm = fitted;
            }
        }
    }
    let mut best = (f64::NEG_INFINITY, bpm, 0.0);
    let mut candidate = bpm - 0.6;
    while candidate <= bpm + 0.6 + 1e-9 {
        let (phase, score) = best_phase(&smooth, fps, candidate, duration);
        if score > best.0 {
            best = (score, candidate, phase);
        }
        candidate += 0.01;
    }
    let (mut score, mut bpm, mut phase) = best;
    for round in [(bpm * 2.0).round() / 2.0, bpm.round()] {
        if (round - bpm).abs() <= 0.05 {
            let (p, s) = best_phase(&smooth, fps, round, duration);
            if s >= score * 0.98 {
                (score, bpm, phase) = (s, round, p);
            }
        }
    }
    let mean = smooth.iter().sum::<f64>() / smooth.len().max(1) as f64;
    // Onsets on the grid against the average frame: 1 is chance.
    let confidence = if mean > 0.0 { ((score / mean - 1.0) / 3.0).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let period = 60.0 / bpm;
    // A beat a hair before the start of the track is the first beat.
    let mut first_beat = phase.rem_euclid(period);
    if first_beat > period - FIRST_BEAT_SLACK {
        first_beat -= period;
    }
    GridFit { bpm, first_beat, confidence }
}
