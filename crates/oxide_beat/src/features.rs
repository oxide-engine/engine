//! Frame features from a short-time Fourier transform.

use crate::decode::Audio;
use crate::fft::Fft;

/// Length of the transform window, in seconds (2048 samples at 44.1 kHz).
pub const WINDOW_SECS: f64 = 0.0464;
/// The spectral flux rises before a hit reaches the centre of the window:
/// each window is centred this share of its length before its frame time,
/// so the onsets land on their time (measured on click tracks).
const FLUX_LEAD: f64 = 0.366;
/// Frames a second (the hop is the nearest whole number of samples).
pub const TARGET_FPS: f64 = 100.0;
/// Log-spaced bands, 30 Hz to 16 kHz.
pub const BANDS: usize = 40;
/// Bands below this centre frequency make the low onset envelope (kick).
pub const LOW_ONSET_HZ: f32 = 150.0;
/// Edges of the three power bands, in Hz.
pub const LOW: (f32, f32) = (20.0, 150.0);
pub const MID: (f32, f32) = (150.0, 4_000.0);
pub const HIGH: (f32, f32) = (4_000.0, 16_000.0);
/// Compression of the band amplitudes: `ln(1 + GAMMA * amplitude)`.
const GAMMA: f32 = 1000.0;

/// Per-frame features of a track.
#[derive(Clone, Debug, Default)]
pub struct Features {
    /// Frames a second.
    pub fps: f64,
    /// Spectral flux over all bands (onset strength).
    pub onset: Vec<f32>,
    /// Spectral flux of the low bands (kicks).
    pub onset_low: Vec<f32>,
    /// Mean square of the samples of the frame (loudness).
    pub power: Vec<f32>,
    pub low: Vec<f32>,
    pub mid: Vec<f32>,
    pub high: Vec<f32>,
    /// Spectral flatness of the high band, 0..1 (noise is flat).
    pub flatness: Vec<f32>,
    /// Compressed band amplitudes (timbre).
    pub bands: Vec<[f32; BANDS]>,
    /// Pitch classes, C = 0.
    pub chroma: Vec<[f32; 12]>,
}

impl Features {
    pub fn len(&self) -> usize {
        self.onset.len()
    }

    pub fn is_empty(&self) -> bool {
        self.onset.is_empty()
    }

    /// The frame at a time (clamped).
    pub fn frame(&self, seconds: f64) -> usize {
        ((seconds * self.fps).round().max(0.0) as usize).min(self.len().saturating_sub(1))
    }

    /// Frames from `start` to `end` seconds (at least one when inside the track).
    pub fn frames(&self, start: f64, end: f64) -> std::ops::Range<usize> {
        let a = ((start * self.fps).floor().max(0.0) as usize).min(self.len());
        let b = ((end * self.fps).ceil().max(0.0) as usize).min(self.len());
        a..b.max((a + 1).min(self.len()))
    }

    pub fn compute(audio: &Audio) -> Self {
        let sr = audio.sample_rate.max(1) as f32;
        let hop = ((f64::from(sr) / TARGET_FPS).round() as usize).max(1);
        let fps = f64::from(sr) / hop as f64;
        let samples = &audio.samples;
        let frames = samples.len().div_ceil(hop);
        // The power of two nearest to the window length.
        let window_len = 1usize << (f64::from(sr) * WINDOW_SECS).log2().round().clamp(8.0, 15.0) as u32;
        let lead = (window_len as f64 * FLUX_LEAD).round() as isize;
        let bin_hz = sr / window_len as f32;
        let nyquist_bin = window_len / 2;
        let bin = |hz: f32| ((hz / bin_hz).round() as usize).clamp(1, nyquist_bin);

        // Band edges, log spaced; every band has at least one bin.
        let top = HIGH.1.min(sr * 0.45);
        let mut edges = Vec::with_capacity(BANDS + 1);
        for i in 0..=BANDS {
            let hz = 30.0 * (top / 30.0).powf(i as f32 / BANDS as f32);
            edges.push(bin(hz));
        }
        let ranges: Vec<(usize, usize)> = (0..BANDS).map(|i| (edges[i], edges[i + 1].max(edges[i] + 1))).collect();
        let low_bands: Vec<usize> = (0..BANDS).filter(|i| (ranges[*i].0 as f32 + 0.5) * bin_hz < LOW_ONSET_HZ).collect();
        let (low_a, low_b) = (bin(LOW.0), bin(LOW.1));
        let (mid_a, mid_b) = (bin(MID.0), bin(MID.1));
        let (high_a, high_b) = (bin(HIGH.0.min(top * 0.5)), bin(top));
        // Pitch class of each bin from 55 Hz to 4 kHz.
        let chroma_bins: Vec<(usize, usize)> = (bin(55.0)..bin(4_000.0))
            .map(|k| {
                let hz = k as f32 * bin_hz;
                let midi = (12.0 * (hz / 440.0).log2() + 69.0).round() as i32;
                (k, midi.rem_euclid(12) as usize)
            })
            .collect();

        let window: Vec<f32> =
            (0..window_len).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / window_len as f32).cos()).collect();
        // A full-scale sine has amplitude 1 after this.
        let scale = 2.0 / window.iter().sum::<f32>();
        let fft = Fft::new(window_len);

        let mut out = Self { fps, ..Self::default() };
        out.onset.reserve(frames);
        let (mut re, mut im) = (vec![0.0f32; window_len], vec![0.0f32; window_len]);
        let mut mag = vec![0.0f32; nyquist_bin + 1];
        let mut previous = [0.0f32; BANDS];
        for frame in 0..frames {
            let center = (frame * hop + hop / 2) as isize - lead;
            let start = center - (window_len / 2) as isize;
            for i in 0..window_len {
                let index = start + i as isize;
                re[i] = if index >= 0 && (index as usize) < samples.len() { samples[index as usize] * window[i] } else { 0.0 };
                im[i] = 0.0;
            }
            fft.run(&mut re, &mut im);
            for k in 0..=nyquist_bin {
                mag[k] = re[k].hypot(im[k]) * scale;
            }
            let mut bands = [0.0f32; BANDS];
            for (b, (a, z)) in ranges.iter().enumerate() {
                let z = (*z).min(nyquist_bin + 1);
                let power: f32 = mag[*a..z].iter().map(|m| m * m).sum::<f32>() / (z - a).max(1) as f32;
                bands[b] = (1.0 + GAMMA * power.sqrt()).ln();
            }
            let flux = |set: &mut dyn Iterator<Item = usize>| -> f32 { set.map(|b| (bands[b] - previous[b]).max(0.0)).sum() };
            out.onset.push(if frame == 0 { 0.0 } else { flux(&mut (0..BANDS)) });
            out.onset_low.push(if frame == 0 { 0.0 } else { flux(&mut low_bands.iter().copied()) });
            previous = bands;
            out.bands.push(bands);

            let band_power = |a: usize, b: usize| mag[a..b.max(a + 1).min(nyquist_bin + 1)].iter().map(|m| m * m).sum::<f32>();
            out.low.push(band_power(low_a, low_b));
            out.mid.push(band_power(mid_a, mid_b));
            out.high.push(band_power(high_a, high_b));
            // Flatness: geometric over arithmetic mean of the high-band power.
            let slice = &mag[high_a..high_b.max(high_a + 1).min(nyquist_bin + 1)];
            let n = slice.len().max(1) as f32;
            let arithmetic = slice.iter().map(|m| m * m).sum::<f32>() / n;
            let geometric = (slice.iter().map(|m| (m * m + 1e-12).ln()).sum::<f32>() / n).exp();
            out.flatness.push(if arithmetic > 1e-10 { (geometric / arithmetic).clamp(0.0, 1.0) } else { 0.0 });

            let mut chroma = [0.0f32; 12];
            for (k, class) in &chroma_bins {
                chroma[*class] += mag[*k];
            }
            out.chroma.push(chroma);

            let a = (frame * hop).min(samples.len());
            let b = ((frame + 1) * hop).min(samples.len());
            let power = if b > a { samples[a..b].iter().map(|s| s * s).sum::<f32>() / (b - a) as f32 } else { 0.0 };
            out.power.push(power);
        }
        out
    }
}
