//! Audio analysis of the mixer buses, for music-driven visuals and games
//! (`docs/live.md`, "Ingressi").
//!
//! Every bus has an [`AnalyzerTap`]: a kira effect placed before the fader
//! copies the mono mix of the bus into a lock-free ring buffer in the audio
//! thread. Once a frame (`PreUpdate`) the game reads the latest
//! [`FFT_SIZE`] samples of each bus and computes, at control rate:
//!
//! - RMS and peak;
//! - three bands (low 20–250 Hz, mid 250 Hz–4 kHz, high 4–16 kHz) and a
//!   [`SPECTRUM_BANDS`]-band logarithmic spectrum (30 Hz–16 kHz);
//! - onsets (hits) overall and per band, from the spectral flux with an
//!   adaptive threshold;
//! - a tempo estimate (BPM) from the low-band onsets of one bus.
//!
//! All levels are normalised to 0..1 from decibels (see [`normalize_db`]), so
//! that patches and games can use them without knowing the mix.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use bevy::prelude::*;
use kira::Frame;
use kira::effect::{Effect, EffectBuilder};
use kira::info::Info;
pub use oxide_protocol::live::BusAnalysis;

use crate::AudioEngine;

/// Samples kept by the tap of a bus (power of two).
pub const TAP_SIZE: usize = 4096;
/// Window of the FFT (power of two): ~21 ms at 48 kHz.
pub const FFT_SIZE: usize = 1024;
/// Bands of the logarithmic spectrum.
pub const SPECTRUM_BANDS: usize = 16;
/// Edges of the three bands, in Hz.
pub const LOW_BAND: (f32, f32) = (20.0, 250.0);
pub const MID_BAND: (f32, f32) = (250.0, 4_000.0);
pub const HIGH_BAND: (f32, f32) = (4_000.0, 16_000.0);
/// Range of the logarithmic spectrum, in Hz.
pub const SPECTRUM_RANGE: (f32, f32) = (30.0, 16_000.0);
/// Minimum time between two onsets of the same band.
const ONSET_GAP_SECS: f64 = 0.09;
/// `since_kick` before the first kick (JSON has no infinity).
pub const NO_KICK: f32 = 1.0e6;
/// The bus whose kicks give the tempo, when it has signal.
pub const DEFAULT_BPM_BUS: &str = "Music";

/// One of the three bands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Band {
    Low,
    Mid,
    High,
}

impl Band {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "low" | "bass" => Some(Self::Low),
            "mid" | "mids" => Some(Self::Mid),
            "high" | "highs" | "treble" => Some(Self::High),
            _ => None,
        }
    }
}

/// Decibels (−54..−6 dBFS) to 0..1: the range where music moves.
pub fn normalize_db(db: f32) -> f32 {
    ((db + 54.0) / 48.0).clamp(0.0, 1.0)
}

/// Linear amplitude to 0..1 through [`normalize_db`].
pub fn normalize_amplitude(amplitude: f32) -> f32 {
    if amplitude <= 1e-6 { 0.0 } else { normalize_db(20.0 * amplitude.log10()) }
}

// ---- Audio thread ------------------------------------------------------------

/// The last [`TAP_SIZE`] mono samples of a bus, written by the audio thread
/// and read by the game. A reader may see a few samples of the next block:
/// harmless for analysis.
pub struct AnalyzerTap {
    samples: Box<[AtomicU32]>,
    written: AtomicUsize,
    sample_rate: AtomicU32,
}

impl Default for AnalyzerTap {
    fn default() -> Self {
        Self {
            samples: (0..TAP_SIZE).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicUsize::new(0),
            sample_rate: AtomicU32::new(48_000),
        }
    }
}

impl AnalyzerTap {
    /// Copies the latest `out.len()` samples (oldest first) and answers with
    /// the sample rate and how many samples were ever written.
    pub fn latest(&self, out: &mut [f32]) -> (u32, usize) {
        let written = self.written.load(Ordering::Acquire);
        let count = out.len().min(TAP_SIZE);
        for (i, slot) in out.iter_mut().take(count).enumerate() {
            let index = (written + TAP_SIZE - count + i) % TAP_SIZE;
            *slot = f32::from_bits(self.samples[index].load(Ordering::Relaxed));
        }
        (self.sample_rate.load(Ordering::Relaxed), written)
    }

    /// Writes samples as the audio thread does (tests, generated input).
    pub fn push(&self, samples: &[f32], sample_rate: u32) {
        let mut written = self.written.load(Ordering::Relaxed);
        for sample in samples {
            self.samples[written % TAP_SIZE].store(sample.to_bits(), Ordering::Relaxed);
            written = written.wrapping_add(1);
        }
        self.sample_rate.store(sample_rate, Ordering::Relaxed);
        self.written.store(written, Ordering::Release);
    }
}

pub(crate) struct AnalyzerBuilder(pub Arc<AnalyzerTap>);

impl EffectBuilder for AnalyzerBuilder {
    type Handle = ();

    fn build(self) -> (Box<dyn Effect>, Self::Handle) {
        (Box::new(AnalyzerEffect { tap: self.0 }), ())
    }
}

/// Lets the signal through and copies its mono mix into the tap.
struct AnalyzerEffect {
    tap: Arc<AnalyzerTap>,
}

impl Effect for AnalyzerEffect {
    fn process(&mut self, input: &mut [Frame], dt: f64, _info: &Info) {
        if input.is_empty() || dt <= 0.0 {
            return;
        }
        let tap = &self.tap;
        let mut written = tap.written.load(Ordering::Relaxed);
        for frame in input.iter() {
            let mono = (frame.left + frame.right) * 0.5;
            tap.samples[written % TAP_SIZE].store(mono.to_bits(), Ordering::Relaxed);
            written = written.wrapping_add(1);
        }
        tap.sample_rate.store((1.0 / dt).round() as u32, Ordering::Relaxed);
        tap.written.store(written, Ordering::Release);
    }
}

// ---- FFT ---------------------------------------------------------------------

/// In-place radix-2 FFT of `re`/`im` (length a power of two).
pub fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -2.0 * std::f32::consts::PI / len as f32;
        let (w_im, w_re) = angle.sin_cos();
        for start in (0..n).step_by(len) {
            let (mut cur_re, mut cur_im) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let a = start + k;
                let b = a + len / 2;
                let t_re = re[b] * cur_re - im[b] * cur_im;
                let t_im = re[b] * cur_im + im[b] * cur_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
                let next_re = cur_re * w_re - cur_im * w_im;
                cur_im = cur_re * w_im + cur_im * w_re;
                cur_re = next_re;
            }
        }
        len <<= 1;
    }
}

// ---- Analysis of one bus -------------------------------------------------------

/// Spectral flux history of one band, for the adaptive onset threshold.
#[derive(Default, Clone)]
struct OnsetDetector {
    history: VecDeque<f32>,
    previous: f32,
    last_onset: Option<f64>,
}

impl OnsetDetector {
    /// About one second of frames.
    const HISTORY: usize = 48;

    fn push(&mut self, flux: f32, now: f64) -> bool {
        let count = self.history.len().max(1) as f32;
        let mean = self.history.iter().sum::<f32>() / count;
        let variance = self.history.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / count;
        let threshold = mean * 1.3 + variance.sqrt() * 1.2 + 0.02;
        let rising = flux > self.previous;
        let gap = self.last_onset.is_none_or(|last| now - last >= ONSET_GAP_SECS);
        let warm = self.history.len() >= 6;
        let onset = warm && rising && gap && flux > threshold;
        if onset {
            self.last_onset = Some(now);
        }
        self.previous = flux;
        self.history.push_back(flux);
        while self.history.len() > Self::HISTORY {
            self.history.pop_front();
        }
        onset
    }
}

/// The analysis of one bus, frame after frame.
#[derive(Clone)]
pub struct BusAnalyzer {
    window: Vec<f32>,
    previous: Vec<f32>,
    detectors: [OnsetDetector; 4],
    last_written: usize,
    pub result: BusAnalysis,
}

impl Default for BusAnalyzer {
    fn default() -> Self {
        let window = (0..FFT_SIZE)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (FFT_SIZE - 1) as f32).cos())
            .collect();
        Self {
            window,
            previous: vec![0.0; FFT_SIZE / 2],
            detectors: Default::default(),
            last_written: usize::MAX,
            result: BusAnalysis { spectrum: vec![0.0; SPECTRUM_BANDS], since_kick: NO_KICK, ..default() },
        }
    }
}

impl BusAnalyzer {
    /// Analyses the latest [`FFT_SIZE`] samples at time `now` (seconds).
    pub fn process(&mut self, samples: &[f32], sample_rate: u32, now: f64) -> &BusAnalysis {
        let n = FFT_SIZE;
        let rate = sample_rate.max(1) as f32;
        let mut re = vec![0.0f32; n];
        let mut im = vec![0.0f32; n];
        let offset = samples.len().saturating_sub(n);
        let mut peak = 0.0f32;
        let mut square = 0.0f32;
        for (i, sample) in samples[offset..].iter().enumerate() {
            peak = peak.max(sample.abs());
            square += sample * sample;
            re[i] = sample * self.window[i];
        }
        let rms = (square / n as f32).sqrt();
        fft(&mut re, &mut im);
        // |X| scaled so that a full-scale sine reads about 1 in its bin.
        let scale = 4.0 / n as f32;
        let magnitude: Vec<f32> = (0..n / 2).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt() * scale).collect();
        let bin_hz = rate / n as f32;
        let bins = |lo: f32, hi: f32| {
            let first = ((lo / bin_hz).floor() as usize).clamp(1, n / 2 - 1);
            let last = ((hi / bin_hz).ceil() as usize).clamp(first + 1, n / 2);
            first..last
        };
        // Band level: amplitude of the energy in the band (Hann ENBW 1.5).
        let band_level = |range: std::ops::Range<usize>| {
            let energy: f32 = magnitude[range].iter().map(|m| m * m).sum();
            normalize_amplitude((energy / 1.5).sqrt())
        };
        let low = bins(LOW_BAND.0, LOW_BAND.1);
        let mid = bins(MID_BAND.0, MID_BAND.1);
        let high = bins(HIGH_BAND.0, HIGH_BAND.1);
        let result = &mut self.result;
        result.rms = normalize_amplitude(rms * std::f32::consts::SQRT_2);
        result.peak = normalize_amplitude(peak);
        result.low = band_level(low.clone());
        result.mid = band_level(mid.clone());
        result.high = band_level(high.clone());
        let (lo, hi) = (SPECTRUM_RANGE.0.ln(), SPECTRUM_RANGE.1.ln());
        result.spectrum.resize(SPECTRUM_BANDS, 0.0);
        for (band, value) in result.spectrum.iter_mut().enumerate() {
            let from = (lo + (hi - lo) * band as f32 / SPECTRUM_BANDS as f32).exp();
            let to = (lo + (hi - lo) * (band + 1) as f32 / SPECTRUM_BANDS as f32).exp();
            *value = band_level(bins(from, to));
        }
        // Spectral flux on log-compressed magnitudes.
        let compressed: Vec<f32> = magnitude.iter().map(|m| (1.0 + 200.0 * m).ln()).collect();
        let flux = |range: std::ops::Range<usize>| {
            let width = range.len().max(1) as f32;
            range.map(|k| (compressed[k] - self.previous[k]).max(0.0)).sum::<f32>() / width.sqrt()
        };
        let fluxes = [flux(bins(LOW_BAND.0, HIGH_BAND.1)), flux(low), flux(mid), flux(high)];
        self.previous = compressed;
        let onsets: Vec<bool> = fluxes.iter().zip(self.detectors.iter_mut()).map(|(flux, detector)| detector.push(*flux, now)).collect();
        let result = &mut self.result;
        result.onset = onsets[0];
        result.onset_low = onsets[1];
        result.onset_mid = onsets[2];
        result.onset_high = onsets[3];
        result.since_kick = self.detectors[1].last_onset.map_or(NO_KICK, |last| ((now - last) as f32).min(NO_KICK));
        &self.result
    }

    /// Time of the last low-band onset.
    pub fn last_kick(&self) -> Option<f64> {
        self.detectors[1].last_onset
    }
}

// ---- Tempo -------------------------------------------------------------------

/// Tempo from onset times: a histogram of the intervals between near onsets,
/// folded into 80..160 BPM.
#[derive(Default, Clone)]
pub struct BpmEstimator {
    onsets: VecDeque<f64>,
    pub bpm: f32,
    pub confidence: f32,
}

impl BpmEstimator {
    const WINDOW_SECS: f64 = 12.0;
    const MIN_BPM: f32 = 80.0;
    const MAX_BPM: f32 = 160.0;

    pub fn push(&mut self, time: f64) {
        self.onsets.push_back(time);
        while self.onsets.front().is_some_and(|first| time - first > Self::WINDOW_SECS) {
            self.onsets.pop_front();
        }
        self.estimate();
    }

    /// Forgets old onsets when the music stops.
    pub fn decay(&mut self, now: f64) {
        while self.onsets.front().is_some_and(|first| now - first > Self::WINDOW_SECS) {
            self.onsets.pop_front();
        }
        if self.onsets.len() < 4 {
            self.confidence = 0.0;
        }
    }

    fn fold(mut bpm: f32) -> f32 {
        while bpm < Self::MIN_BPM {
            bpm *= 2.0;
        }
        while bpm >= Self::MAX_BPM {
            bpm *= 0.5;
        }
        bpm
    }

    fn estimate(&mut self) {
        if self.onsets.len() < 4 {
            return;
        }
        // Bins of 0.5 BPM.
        let bins = ((Self::MAX_BPM - Self::MIN_BPM) * 2.0) as usize;
        let mut histogram = vec![0.0f32; bins];
        let onsets: Vec<f64> = self.onsets.iter().copied().collect();
        let mut total = 0.0;
        for (i, a) in onsets.iter().enumerate() {
            for b in onsets.iter().skip(i + 1).take(4) {
                let interval = (b - a) as f32;
                if !(0.2..=2.5).contains(&interval) {
                    continue;
                }
                let bpm = Self::fold(60.0 / interval);
                let center = (bpm - Self::MIN_BPM) * 2.0;
                for offset in -3i32..=3 {
                    let index = center.round() as i32 + offset;
                    if (0..bins as i32).contains(&index) {
                        let weight = 1.0 - (index as f32 - center).abs() / 4.0;
                        if weight > 0.0 {
                            histogram[index as usize] += weight;
                            total += weight;
                        }
                    }
                }
            }
        }
        let Some((best, weight)) = histogram.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)) else { return };
        if total <= 0.0 {
            return;
        }
        // Weighted mean around the peak for sub-bin precision.
        let (mut sum, mut weights) = (0.0, 0.0);
        for index in best.saturating_sub(2)..(best + 3).min(bins) {
            sum += histogram[index] * (Self::MIN_BPM + index as f32 * 0.5);
            weights += histogram[index];
        }
        let bpm = if weights > 0.0 { sum / weights } else { Self::MIN_BPM + best as f32 * 0.5 };
        let confidence = (weight * 7.0 / total).clamp(0.0, 1.0);
        self.bpm = if self.bpm > 0.0 && (self.bpm - bpm).abs() < 3.0 { self.bpm * 0.7 + bpm * 0.3 } else { bpm };
        self.confidence = confidence;
    }
}

// ---- Resource ------------------------------------------------------------------

/// The analysis of every bus, updated once a frame. Read it from systems,
/// from Tarsia (`audio.*`) and from patches.
#[derive(Resource, Default)]
pub struct AudioAnalysis {
    pub buses: Vec<BusAnalysis>,
    /// Estimated tempo (0 = unknown) and how sure the estimate is.
    pub bpm: f32,
    pub bpm_confidence: f32,
    /// The bus whose kicks give the tempo.
    pub bpm_bus: String,
    /// The bus chosen for the tempo; empty: automatic (see [`tempo_bus_for`]).
    pub tempo_bus: String,
    pub sample_rate: u32,
    analyzers: HashMap<String, BusAnalyzer>,
    tempo: BpmEstimator,
    scratch: Vec<f32>,
}

impl AudioAnalysis {
    pub fn bus(&self, name: &str) -> Option<&BusAnalysis> {
        self.buses.iter().find(|bus| bus.bus.eq_ignore_ascii_case(name))
    }

    /// A band of a bus, 0 if the bus does not exist.
    pub fn band(&self, bus: &str, band: Band) -> f32 {
        self.bus(bus).map_or(0.0, |bus| match band {
            Band::Low => bus.low,
            Band::Mid => bus.mid,
            Band::High => bus.high,
        })
    }

    /// One band of the logarithmic spectrum.
    pub fn spectrum(&self, bus: &str, index: usize) -> f32 {
        self.bus(bus).and_then(|bus| bus.spectrum.get(index).copied()).unwrap_or(0.0)
    }

    pub fn onset(&self, bus: &str, band: Option<Band>) -> bool {
        self.bus(bus).is_some_and(|bus| match band {
            None => bus.onset,
            Some(Band::Low) => bus.onset_low,
            Some(Band::Mid) => bus.onset_mid,
            Some(Band::High) => bus.onset_high,
        })
    }

    /// Analyses a block of samples as if it came from `bus` (tests, inputs
    /// outside the mixer).
    pub fn analyze(&mut self, bus: &str, samples: &[f32], sample_rate: u32, now: f64) {
        let analyzer = self.analyzers.entry(bus.to_owned()).or_default();
        let result = analyzer.process(samples, sample_rate, now).clone();
        let kick = result.onset_low;
        let result = BusAnalysis { bus: bus.to_owned(), ..result };
        match self.buses.iter_mut().find(|row| row.bus == bus) {
            Some(row) => *row = result,
            None => self.buses.push(result),
        }
        if bus == self.bpm_bus || self.bpm_bus.is_empty() {
            self.bpm_bus = bus.to_owned();
            if kick {
                self.tempo.push(now);
            }
            self.tempo.decay(now);
            self.bpm = self.tempo.bpm;
            self.bpm_confidence = self.tempo.confidence;
        }
        self.sample_rate = sample_rate;
    }

    pub fn state(&self) -> oxide_protocol::live::AnalysisState {
        oxide_protocol::live::AnalysisState {
            buses: self.buses.clone(),
            bpm: self.bpm,
            bpm_confidence: self.bpm_confidence,
            bpm_bus: self.bpm_bus.clone(),
            tempo_bus: self.tempo_bus.clone(),
            sample_rate: self.sample_rate,
        }
    }
}

/// Below this RMS (0..1) a bus counts as silent for the tempo.
const TEMPO_SIGNAL: f32 = 0.05;

/// The bus whose hits give the tempo: the chosen one, else the Music bus
/// while it has signal, then the line-in while it has signal, else Master.
pub fn tempo_bus_for(analysis: &AudioAnalysis) -> String {
    let chosen = analysis.tempo_bus.trim();
    if !chosen.is_empty() {
        // The name as the mixer spells it.
        return analysis.bus(chosen).map_or_else(|| chosen.to_owned(), |bus| bus.bus.clone());
    }
    let loud = |name: &str| analysis.bus(name).is_some_and(|bus| bus.rms >= TEMPO_SIGNAL);
    if loud(DEFAULT_BPM_BUS) {
        DEFAULT_BPM_BUS.to_owned()
    } else if loud(crate::LINE_IN_BUS) {
        crate::LINE_IN_BUS.to_owned()
    } else {
        "Master".to_owned()
    }
}

/// `PreUpdate`: reads the taps of the buses and analyses them.
pub(crate) fn update_analysis(mut engine: ResMut<AudioEngine>, mut analysis: ResMut<AudioAnalysis>, time: Res<Time<Real>>) {
    let taps = engine.inner.get().tracks.taps();
    let now = time.elapsed_secs_f64();
    let wanted = tempo_bus_for(&analysis);
    if analysis.bpm_bus != wanted {
        analysis.bpm_bus = wanted;
    }
    let mut scratch = std::mem::take(&mut analysis.scratch);
    scratch.resize(FFT_SIZE, 0.0);
    let analysis = &mut *analysis;
    for (name, tap) in &taps {
        let (rate, written) = tap.latest(&mut scratch);
        let analyzer = analysis.analyzers.entry(name.clone()).or_default();
        // Nothing new (silent backend not advanced, paused device): keep it.
        if written == analyzer.last_written {
            continue;
        }
        analyzer.last_written = written;
        analysis.analyze(name, &scratch, rate, now);
    }
    analysis.buses.retain(|bus| taps.iter().any(|(name, _)| *name == bus.bus));
    analysis.scratch = scratch;
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const HOP: usize = 800; // 60 frames per second

    /// A kick (decaying 60 Hz) every `period` seconds, a hi-hat-ish noise
    /// burst in between, for `seconds`.
    fn drum_loop(period: f32, seconds: f32) -> Vec<f32> {
        let count = (seconds * RATE as f32) as usize;
        let mut seed = 12345u32;
        (0..count)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let in_beat = t % period;
                let kick = (2.0 * std::f32::consts::PI * 60.0 * in_beat).sin() * (-in_beat * 18.0).exp() * 0.8;
                let off = (t + period * 0.5) % period;
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0;
                let hat = noise * (-off * 60.0).exp() * 0.15;
                kick + hat
            })
            .collect()
    }

    #[test]
    fn fft_finds_a_sine() {
        let mut re: Vec<f32> = (0..64).map(|i| (2.0 * std::f32::consts::PI * 8.0 * i as f32 / 64.0).sin()).collect();
        let mut im = vec![0.0; 64];
        fft(&mut re, &mut im);
        let magnitude: Vec<f32> = re.iter().zip(&im).map(|(r, i)| (r * r + i * i).sqrt()).collect();
        let peak = magnitude[..32].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(peak, 8);
        assert!((magnitude[8] - 32.0).abs() < 0.01);
    }

    #[test]
    fn bands_follow_the_frequency() {
        let mut analyzer = BusAnalyzer::default();
        let low: Vec<f32> = (0..FFT_SIZE).map(|i| (2.0 * std::f32::consts::PI * 80.0 * i as f32 / RATE as f32).sin() * 0.5).collect();
        let result = analyzer.process(&low, RATE, 0.0).clone();
        assert!(result.low > 0.7, "{result:?}");
        assert!(result.high < 0.2, "{result:?}");
        assert!(result.rms > 0.8);
        let high: Vec<f32> = (0..FFT_SIZE).map(|i| (2.0 * std::f32::consts::PI * 8_000.0 * i as f32 / RATE as f32).sin() * 0.5).collect();
        let result = analyzer.process(&high, RATE, 0.1).clone();
        assert!(result.high > 0.7, "{result:?}");
        assert!(result.low < 0.3, "{result:?}");
        assert_eq!(result.spectrum.len(), SPECTRUM_BANDS);
        let loudest = result.spectrum.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert!(loudest >= SPECTRUM_BANDS - 4, "8 kHz is in the top bands: {:?}", result.spectrum);
    }

    #[test]
    fn silence_is_zero() {
        let mut analyzer = BusAnalyzer::default();
        let result = analyzer.process(&vec![0.0; FFT_SIZE], RATE, 0.0);
        assert_eq!((result.rms, result.low, result.mid, result.high), (0.0, 0.0, 0.0, 0.0));
        assert!(!result.onset);
    }

    #[test]
    fn kicks_give_onsets_and_tempo() {
        let audio = drum_loop(0.5, 10.0);
        let mut analysis = AudioAnalysis { bpm_bus: "Music".into(), ..default() };
        let mut kicks = Vec::new();
        let mut hop = 0;
        while (hop + 1) * HOP + FFT_SIZE < audio.len() {
            let end = hop * HOP + FFT_SIZE;
            let now = end as f64 / RATE as f64;
            analysis.analyze("Music", &audio[end - FFT_SIZE..end], RATE, now);
            if analysis.onset("Music", Some(Band::Low)) {
                kicks.push(now);
            }
            hop += 1;
        }
        assert!(kicks.len() >= 16, "kicks found: {kicks:?}");
        for pair in kicks.windows(2) {
            let gap = pair[1] - pair[0];
            assert!((gap - 0.5).abs() < 0.05 || (gap - 1.0).abs() < 0.05, "kicks every half second: {kicks:?}");
        }
        assert!((analysis.bpm - 120.0).abs() < 2.0, "bpm {} ({})", analysis.bpm, analysis.bpm_confidence);
        assert!(analysis.bpm_confidence > 0.3, "confidence {}", analysis.bpm_confidence);
    }

    #[test]
    fn tempo_bus_prefers_music_then_line_in() {
        let mut analysis = AudioAnalysis::default();
        let row = |bus: &str, rms: f32| BusAnalysis { bus: bus.into(), rms, ..default() };
        analysis.buses = vec![row("Master", 0.3), row("Music", 0.0), row(crate::LINE_IN_BUS, 0.4)];
        assert_eq!(tempo_bus_for(&analysis), crate::LINE_IN_BUS);
        analysis.buses[1].rms = 0.6;
        assert_eq!(tempo_bus_for(&analysis), "Music");
        analysis.buses[1].rms = 0.0;
        analysis.buses[2].rms = 0.0;
        assert_eq!(tempo_bus_for(&analysis), "Master");
        analysis.tempo_bus = "SFX".into();
        assert_eq!(tempo_bus_for(&analysis), "SFX");
    }

    #[test]
    fn tempo_folds_into_range() {
        let mut tempo = BpmEstimator::default();
        // 60 BPM played: read as 120 (double time is the same beat grid).
        for i in 0..12 {
            tempo.push(i as f64);
        }
        assert!((tempo.bpm - 120.0).abs() < 1.0, "{}", tempo.bpm);
        let mut tempo = BpmEstimator::default();
        for i in 0..20 {
            tempo.push(i as f64 * 60.0 / 128.0);
        }
        assert!((tempo.bpm - 128.0).abs() < 1.0, "{}", tempo.bpm);
    }

    #[test]
    fn tap_returns_latest_samples() {
        let tap = AnalyzerTap::default();
        let block: Vec<f32> = (0..TAP_SIZE + 10).map(|i| i as f32).collect();
        tap.push(&block, 44_100);
        let mut out = vec![0.0; 4];
        let (rate, written) = tap.latest(&mut out);
        assert_eq!(rate, 44_100);
        assert_eq!(written, TAP_SIZE + 10);
        let last = (TAP_SIZE + 9) as f32;
        assert_eq!(out, vec![last - 3.0, last - 2.0, last - 1.0, last]);
    }
}
