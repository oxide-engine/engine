//! Tempo from the autocorrelation of the onset envelope.

/// Tempo range of the estimate.
pub const MIN_BPM: f64 = 60.0;
pub const MAX_BPM: f64 = 200.0;
/// Centre and width (octaves) of the log-normal tempo prior.
const PRIOR_BPM: f64 = 120.0;
const PRIOR_OCTAVES: f64 = 1.0;

/// The onset strength with its slow trend removed, rectified and scaled
/// to unit standard deviation.
pub fn onset_envelope(raw: &[f32], fps: f64) -> Vec<f32> {
    if raw.is_empty() {
        return Vec::new();
    }
    let half = ((fps * 0.5).round() as usize).max(1);
    // Moving average over one second, with a prefix sum.
    let mut prefix = Vec::with_capacity(raw.len() + 1);
    prefix.push(0.0f64);
    for v in raw {
        prefix.push(prefix.last().copied().unwrap_or(0.0) + f64::from(*v));
    }
    let mut out: Vec<f32> = (0..raw.len())
        .map(|i| {
            let a = i.saturating_sub(half);
            let b = (i + half + 1).min(raw.len());
            let average = (prefix[b] - prefix[a]) / (b - a) as f64;
            (raw[i] - average as f32).max(0.0)
        })
        .collect();
    let (_, std) = crate::mean_std(&out);
    if std > 1e-9 {
        for v in &mut out {
            *v /= std;
        }
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub struct TempoEstimate {
    pub bpm: f64,
    /// Beat period in frames.
    pub period: f64,
    /// Peak of the weighted score over its mean.
    pub strength: f64,
}

/// Linear interpolation of a sequence at a fractional index.
pub(crate) fn sample(values: &[f64], x: f64) -> f64 {
    if values.is_empty() || x < 0.0 {
        return 0.0;
    }
    let i = x.floor() as usize;
    if i + 1 >= values.len() {
        return values.last().copied().unwrap_or(0.0);
    }
    let t = x - i as f64;
    values[i] * (1.0 - t) + values[i + 1] * t
}

/// The tempo in 60–200 BPM.
pub fn estimate(envelope: &[f32], fps: f64) -> TempoEstimate {
    let min_lag = fps * 60.0 / MAX_BPM;
    let max_lag = fps * 60.0 / MIN_BPM;
    let lags = (max_lag * 2.0).ceil() as usize + 2;
    let n = envelope.len();
    // Autocorrelation, normalised by the overlap.
    let ac: Vec<f64> = (0..lags)
        .map(|lag| {
            if lag >= n {
                return 0.0;
            }
            let sum: f64 = envelope[..n - lag].iter().zip(&envelope[lag..]).map(|(a, b)| f64::from(*a) * f64::from(*b)).sum();
            sum / (n - lag) as f64
        })
        .collect();
    // A score for every lag in steps of a tenth of a frame: the lag, plus
    // half of twice the lag (a real beat period repeats), times the prior.
    let mut best = (0.0f64, min_lag);
    let mut total = 0.0;
    let mut count = 0;
    let mut lag = min_lag;
    while lag <= max_lag {
        let bpm = 60.0 * fps / lag;
        let prior = (-0.5 * ((bpm / PRIOR_BPM).log2() / PRIOR_OCTAVES).powi(2)).exp();
        let score = (sample(&ac, lag) + 0.5 * sample(&ac, 2.0 * lag)) * prior;
        total += score;
        count += 1;
        if score > best.0 {
            best = (score, lag);
        }
        lag += 0.1;
    }
    let mean = if count > 0 { total / count as f64 } else { 0.0 };
    let period = best.1;
    TempoEstimate { bpm: 60.0 * fps / period, period, strength: if mean > 0.0 { best.0 / mean } else { 0.0 } }
}
