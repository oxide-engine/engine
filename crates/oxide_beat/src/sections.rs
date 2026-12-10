//! Energy per beat and sections per bar.

use oxide_protocol::track::{BeatGrid, Section, SectionKind};

use crate::downbeat::beat_times;
use crate::features::{BANDS, Features};
use crate::{db, mean, quantile, zscore};

/// Dynamic range of the energy curve: from the loud end (95th percentile of
/// the beats) down this many decibels maps to 1..0.
const ENERGY_RANGE_DB: f32 = 24.0;
/// Width of the windows compared by the novelty, in bars.
const NOVELTY_BARS: usize = 4;
/// Groups of bands of the timbre vector.
const TIMBRE_GROUPS: usize = 8;

/// Loudness of every beat of the grid, 0..1.
pub fn beat_energy(features: &Features, grid: &BeatGrid, duration: f64) -> Vec<f32> {
    let period = grid.seconds_per_beat();
    let loud: Vec<f32> = beat_times(grid, duration).iter().map(|t| db(mean(features.frames(*t, t + period).map(|f| features.power[f])))).collect();
    let top = quantile(&loud, 0.95);
    loud.iter().map(|v| (((v - (top - ENERGY_RANGE_DB)) / ENERGY_RANGE_DB).clamp(0.0, 1.0) * 1000.0).round() / 1000.0).collect()
}

/// Features of one bar.
#[derive(Clone, Debug, Default)]
pub struct Bar {
    /// Seconds where the bar starts.
    pub start: f64,
    /// Loudness, dB.
    pub loud: f32,
    /// Power of the low band (kick and bass), dB.
    pub low: f32,
    /// Power of the high band, dB.
    pub high: f32,
    /// Flatness of the high band (noise), 0..1.
    pub flatness: f32,
    /// Mean onset strength (percussion).
    pub onsets: f32,
    pub timbre: [f32; TIMBRE_GROUPS],
}

/// Levels below this many decibels under the loudest bars count as silence:
/// a band that is off is "off", however quiet the dither.
const FLOOR_DB: f32 = 40.0;

/// Features of every bar from the first downbeat (a last, partial bar
/// counts if at least half of it is inside the track).
pub fn bars(features: &Features, grid: &BeatGrid, duration: f64) -> Vec<Bar> {
    let mut bars = raw_bars(features, grid, duration);
    fn level(bar: &mut Bar, which: usize) -> &mut f32 {
        match which {
            0 => &mut bar.loud,
            1 => &mut bar.low,
            _ => &mut bar.high,
        }
    }
    for which in 0..3 {
        let values: Vec<f32> = bars.iter_mut().map(|b| *level(b, which)).collect();
        let floor = quantile(&values, 0.95) - FLOOR_DB;
        for bar in &mut bars {
            let value = level(bar, which);
            *value = value.max(floor);
        }
    }
    bars
}

fn raw_bars(features: &Features, grid: &BeatGrid, duration: f64) -> Vec<Bar> {
    let length = grid.seconds_per_bar();
    let mut out = Vec::new();
    let mut start = grid.first_downbeat();
    while start + length * 0.5 < duration {
        let frames = features.frames(start, (start + length).min(duration));
        let mut timbre = [0.0f32; TIMBRE_GROUPS];
        for (g, value) in timbre.iter_mut().enumerate() {
            let bands = g * BANDS / TIMBRE_GROUPS..(g + 1) * BANDS / TIMBRE_GROUPS;
            *value = mean(frames.clone().flat_map(|f| features.bands[f][bands.clone()].iter().copied().collect::<Vec<_>>()));
        }
        out.push(Bar {
            start,
            loud: db(mean(frames.clone().map(|f| features.power[f]))),
            low: db(mean(frames.clone().map(|f| features.low[f]))),
            high: db(mean(frames.clone().map(|f| features.high[f]))),
            flatness: mean(frames.clone().map(|f| features.flatness[f])),
            onsets: mean(frames.clone().map(|f| features.onset[f])),
            timbre,
        });
        start += length;
    }
    out
}

/// Novelty at the start of every bar: the distance between the mean
/// features of the bars before and after (z-scored, loudness and bass
/// weighted more).
pub fn novelty(bars: &[Bar]) -> Vec<f32> {
    let n = bars.len();
    let column = |f: &dyn Fn(&Bar) -> f32| zscore(&bars.iter().map(f).collect::<Vec<_>>());
    let mut columns: Vec<(Vec<f32>, f32)> = vec![
        (column(&|b| b.loud), 1.5),
        (column(&|b| b.low), 1.5),
        (column(&|b| b.high), 1.0),
        (column(&|b| b.flatness), 0.75),
        (column(&|b| b.onsets), 1.0),
    ];
    for g in 0..TIMBRE_GROUPS {
        columns.push((column(&|b| b.timbre[g]), 0.4));
    }
    (0..n)
        .map(|j| {
            if j == 0 {
                return 0.0;
            }
            let left = j.saturating_sub(NOVELTY_BARS)..j;
            let right = j..(j + NOVELTY_BARS).min(n);
            columns
                .iter()
                .map(|(values, weight)| {
                    let a = mean(values[left.clone()].iter().copied());
                    let b = mean(values[right.clone()].iter().copied());
                    (weight * (b - a)).powi(2)
                })
                .sum::<f32>()
                .sqrt()
        })
        .collect()
}

/// Slope per bar of a least-squares line.
fn slope(values: &[f32]) -> f32 {
    let n = values.len();
    if n < 2 {
        return 0.0;
    }
    let mx = (n - 1) as f32 / 2.0;
    let my = mean(values.iter().copied());
    let sxy: f32 = values.iter().enumerate().map(|(i, v)| (i as f32 - mx) * (v - my)).sum();
    let sxx: f32 = (0..n).map(|i| (i as f32 - mx).powi(2)).sum();
    if sxx > 0.0 { sxy / sxx } else { 0.0 }
}

/// The sections of a track.
pub fn find(features: &Features, grid: &BeatGrid, duration: f64) -> Vec<Section> {
    label(&bars(features, grid, duration))
}

/// Loudness within this many dB of the loud end of the track (90th
/// percentile of the bars), and bass within [`FULL_LOW_DB`], make a bar
/// "full": kick and bass at full power.
const FULL_LOUD_DB: f32 = 4.5;
const FULL_LOW_DB: f32 = 6.0;
/// Build-up lengths, counted back from the drop.
const BUILD_BARS: [usize; 3] = [4, 8, 16];

/// Whether every bar is full, with one-bar fills inside a full run kept
/// full and full blips of up to two bars inside quiet parts dropped.
pub fn full_bars(bars: &[Bar]) -> Vec<bool> {
    let loud_top = quantile(&bars.iter().map(|b| b.loud).collect::<Vec<_>>(), 0.9);
    let low_top = quantile(&bars.iter().map(|b| b.low).collect::<Vec<_>>(), 0.9);
    let mut full: Vec<bool> = bars.iter().map(|b| b.loud >= loud_top - FULL_LOUD_DB && b.low >= low_top - FULL_LOW_DB).collect();
    let n = full.len();
    for j in 1..n.saturating_sub(1) {
        if !full[j] && full[j - 1] && full[j + 1] {
            full[j] = true;
        }
    }
    let mut j = 0;
    while j < n {
        if full[j] {
            let end = (j..n).find(|k| !full[*k]).unwrap_or(n);
            if end - j <= 2 && j > 0 && end < n {
                full[j..end].fill(false);
            }
            j = end;
        } else {
            j += 1;
        }
    }
    full
}

/// The tension of every bar: high band, noise and onsets (z-scores).
fn tension(bars: &[Bar]) -> Vec<f32> {
    let high = zscore(&bars.iter().map(|b| b.high).collect::<Vec<_>>());
    let flat = zscore(&bars.iter().map(|b| b.flatness).collect::<Vec<_>>());
    let onsets = zscore(&bars.iter().map(|b| b.onsets).collect::<Vec<_>>());
    (0..bars.len()).map(|i| high[i] + flat[i] + 0.5 * onsets[i]).collect()
}

/// The build-up at the end of the quiet bars `a..b` before a drop: the
/// length (4, 8 or 16 bars, leaving at least 4 bars before it) whose
/// tension stands out most from the bars before it; all of a region of 4
/// bars or less.
fn build_start(tension: &[f32], a: usize, b: usize) -> usize {
    let len = b - a;
    if len <= 4 {
        return a;
    }
    let mut best = (f32::NEG_INFINITY, b - 4);
    for length in BUILD_BARS {
        if length + 4 > len {
            continue;
        }
        let start = b - length;
        let inside = mean(tension[start..b].iter().copied());
        let before = mean(tension[a..start].iter().copied());
        // Rising inside counts too: risers climb to the drop.
        let score = inside - before + slope(&tension[start..b]) * length as f32 * 0.5;
        if score > best.0 {
            best = (score, start);
        }
    }
    best.1
}

/// The strongest novelty on the 4-bar grid of `a..b` (counted from `a`),
/// if it stands out: where a quiet region changes character.
fn split(novelty: &[f32], a: usize, b: usize) -> Option<usize> {
    let threshold = (quantile(novelty, 0.5) + crate::mean_std(novelty).1).max(1.0);
    (a + 4..b.saturating_sub(3)).step_by(4).filter(|j| novelty[*j] >= threshold).max_by(|x, y| novelty[*x].total_cmp(&novelty[*y]))
}

/// Names the parts of a track, from per-bar features:
///
/// - a *drop* starts on the exact bar where the full energy (kick and bass)
///   comes back after quieter bars; its end is moved to make its length a
///   multiple of 4 bars when it is one bar short (the fill of its last bar);
/// - before a drop, the *build-up* is the last 4, 8 or 16 bars of the quiet
///   part (counted back from the drop) whose high band, noise and onsets
///   rise most; a quiet part of 4 bars or less is all build-up;
/// - quiet bars at the start are the *intro* (until a strong change where
///   the bass leaves, which starts a break), between drops the *break*,
///   after the last drop the *outro*; a full start is the intro.
pub fn label(bars: &[Bar]) -> Vec<Section> {
    let n = bars.len();
    if n == 0 {
        return vec![Section { bar: 0, kind: SectionKind::Intro }];
    }
    let full = full_bars(bars);
    let tension = tension(bars);
    let novelty = novelty(bars);
    // Runs of full bars, at least 4 long.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut j = 0;
    while j < n {
        if full[j] {
            let end = (j..n).find(|k| !full[*k]).unwrap_or(n);
            if end - j >= 4 {
                runs.push((j, end));
            }
            j = end;
        } else {
            j += 1;
        }
    }
    for i in 0..runs.len() {
        let (a, b) = runs[i];
        let limit = runs.get(i + 1).map_or(n, |next| next.0);
        if (b - a) % 4 == 3 && b < limit {
            runs[i].1 = b + 1;
        }
    }
    let mut out: Vec<Section> = Vec::new();
    let mut push = |bar: usize, kind: SectionKind| {
        if out.last().is_none_or(|last: &Section| last.kind != kind || kind == SectionKind::Drop) && out.last().is_none_or(|last| last.bar < bar as u32) {
            out.push(Section { bar: bar as u32, kind });
        } else if out.last().is_some_and(|last| last.bar == bar as u32) {
            if let Some(last) = out.last_mut() {
                last.kind = kind;
            }
        }
    };
    let low = |a: usize, b: usize| mean(bars[a..b].iter().map(|bar| bar.low));
    let mut cursor = 0;
    for (index, &(a, b)) in runs.iter().enumerate() {
        if a > cursor {
            // The quiet bars before this drop.
            let build = build_start(&tension, cursor, a);
            if build > cursor {
                if index == 0 {
                    push(cursor, SectionKind::Intro);
                    if let Some(at) = split(&novelty, cursor, build).filter(|at| low(*at, build) < low(cursor, *at) - 6.0) {
                        push(at, SectionKind::Break);
                    }
                } else {
                    push(cursor, SectionKind::Break);
                }
            }
            push(build, SectionKind::Build);
            push(a, SectionKind::Drop);
        } else {
            // The track starts full.
            push(a, SectionKind::Intro);
        }
        cursor = b;
    }
    if cursor < n {
        push(cursor, if runs.is_empty() { SectionKind::Intro } else { SectionKind::Outro });
    }
    if let Some(first) = out.first_mut() {
        first.bar = 0;
    }
    out
}

/// The strongest novelty peaks on the 4-bar grid (for inspection).
pub fn boundaries(novelty: &[f32]) -> Vec<usize> {
    let n = novelty.len();
    std::iter::once(0).chain(split_all(novelty, n)).collect()
}

fn split_all(novelty: &[f32], n: usize) -> Vec<usize> {
    let threshold = (quantile(novelty, 0.5) + crate::mean_std(novelty).1).max(1.0);
    (4..n).step_by(4).filter(|j| novelty[*j] >= threshold).collect()
}
