//! The technical measures of a clip: sample peak, RMS, loudness (LUFS).

use crate::sound::Sound;
use crate::to_db;

/// What the waveform editor shows about a clip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measures {
    /// The highest sample, dBFS.
    pub peak_db: f32,
    /// The average power over the whole clip, dBFS (a full-scale sine is -3).
    pub rms_db: f32,
    /// Integrated loudness, ITU-R BS.1770-4. `None` for silence.
    pub lufs: Option<f32>,
    /// The loudest 400 ms.
    pub momentary_max: Option<f32>,
    /// The average of the samples, -1..1: away from 0 the cuts click.
    pub dc_offset: f32,
    /// Samples at full scale: more than a few in a row is clipping.
    pub clipped: usize,
    /// How often the wave changes sign, per second.
    pub zero_crossings_per_second: f32,
}

/// Measures a range of the clip, in seconds.
pub fn measure(sound: &Sound, range: (f64, f64)) -> Measures {
    let frames = sound.part(range);
    let channels = sound.channels();
    let (mut peak, mut power, mut sum, mut clipped, mut crossings) = (0.0f32, 0.0f64, 0.0f64, 0usize, 0usize);
    let mut before: Option<f32> = None;
    for frame in frames {
        for sample in &frame[..channels] {
            peak = peak.max(sample.abs());
            power += f64::from(*sample) * f64::from(*sample);
            sum += f64::from(*sample);
            clipped += usize::from(sample.abs() >= 0.9999);
        }
        let mix = frame[0] + frame[1];
        crossings += usize::from(before.is_some_and(|before| (before < 0.0) != (mix < 0.0)));
        before = Some(mix);
    }
    let count = (frames.len() * channels).max(1) as f64;
    let (lufs, momentary_max) = loudness(frames, channels, sound.sample_rate);
    Measures {
        peak_db: to_db(peak),
        rms_db: to_db((power / count).sqrt() as f32),
        lufs,
        momentary_max,
        dc_offset: (sum / count) as f32,
        clipped,
        zero_crossings_per_second: (crossings as f64 * f64::from(sound.sample_rate) / frames.len().max(1) as f64) as f32,
    }
}

/// A second-order filter (direct form II transposed).
#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The K weighting of BS.1770 at any sample rate: a high shelf (the head) and
/// a high-pass (bass counts less).
fn k_weighting(sample_rate: u32) -> [Biquad; 2] {
    let rate = f64::from(sample_rate.max(1));
    let shelf = {
        let (f0, gain, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let vh = 10f64.powf(gain / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        Biquad {
            b: [(vh + vb * k / q + k * k) / a0, 2.0 * (k * k - vh) / a0, (vh - vb * k / q + k * k) / a0],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            z: [0.0; 2],
        }
    };
    let high_pass = {
        let (f0, q) = (38.13547087602444, 0.5003270373238773);
        let k = (std::f64::consts::PI * f0 / rate).tan();
        let a0 = 1.0 + k / q + k * k;
        Biquad { b: [1.0, -2.0, 1.0], a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0], z: [0.0; 2] }
    };
    [shelf, high_pass]
}

fn to_lufs(power: f64) -> f64 {
    -0.691 + 10.0 * power.max(1e-20).log10()
}

/// Integrated loudness with the two gates of the standard, and the loudest
/// block. Blocks last 400 ms, one every 100; a shorter clip is one block.
fn loudness(frames: &[[f32; 2]], channels: usize, sample_rate: u32) -> (Option<f32>, Option<f32>) {
    let step = (sample_rate as usize / 10).max(1);
    let mut filters = [k_weighting(sample_rate); 2];
    // The weighted power of every 100 ms.
    let mut steps: Vec<f64> = Vec::with_capacity(frames.len() / step + 1);
    for chunk in frames.chunks(step) {
        let mut sum = 0.0f64;
        for frame in chunk {
            for (channel, filter) in filters.iter_mut().enumerate().take(channels) {
                let [shelf, high_pass] = filter;
                let y = high_pass.run(shelf.run(f64::from(frame[channel])));
                sum += y * y;
            }
        }
        if chunk.len() == step || steps.len() < 4 {
            steps.push(sum / chunk.len() as f64);
        }
    }
    let width = steps.len().min(4);
    if width == 0 {
        return (None, None);
    }
    let blocks: Vec<f64> = steps.windows(width).map(|w| w.iter().sum::<f64>() / width as f64).collect();
    let average = |gate: f64| {
        let (sum, count) = blocks.iter().filter(|p| to_lufs(**p) > gate).fold((0.0, 0usize), |(s, c), p| (s + p, c + 1));
        (count > 0).then(|| sum / count as f64)
    };
    let integrated = average(-70.0).and_then(|power| average((to_lufs(power) - 10.0).max(-70.0))).map(|power| to_lufs(power) as f32);
    let loudest = blocks.iter().copied().fold(0.0, f64::max);
    (integrated, integrated.map(|_| to_lufs(loudest) as f32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::sine;

    /// EBU Tech 3341, case 1: a stereo 1 kHz sine with peaks at -23 dBFS is -23 LUFS.
    #[test]
    fn a_reference_tone_has_the_loudness_of_the_standard() {
        for rate in [44_100, 48_000, 96_000] {
            let mut tone = sine(1000.0, crate::from_db(-23.0), 5.0, rate);
            tone.mono = false;
            let measures = measure(&tone, (0.0, 5.0));
            assert!((measures.lufs.unwrap() + 23.0).abs() < 0.1, "{rate}: {:?}", measures.lufs);
            assert!((measures.peak_db + 23.0).abs() < 0.05);
            assert!((measures.rms_db + 26.01).abs() < 0.05);
            assert!((measures.zero_crossings_per_second - 2000.0).abs() < 2.0);
        }
    }

    /// Case 3 of the same document: quiet parts are gated out.
    #[test]
    fn quiet_parts_do_not_count() {
        let mut tone = sine(1000.0, crate::from_db(-36.0), 10.0, 48_000);
        tone.frames.extend(sine(1000.0, crate::from_db(-23.0), 60.0, 48_000).frames);
        tone.frames.extend(sine(1000.0, crate::from_db(-36.0), 10.0, 48_000).frames);
        tone.mono = false;
        let lufs = measure(&tone, (0.0, 80.0)).lufs.unwrap();
        assert!((lufs + 23.0).abs() < 0.1, "{lufs}");
    }

    #[test]
    fn silence_and_very_short_clips_are_measured_too() {
        let silence = Sound::new(vec![[0.0; 2]; 48_000], 48_000);
        let measures = measure(&silence, (0.0, 1.0));
        assert_eq!((measures.lufs, measures.momentary_max), (None, None));
        assert!(measures.peak_db < -140.0);
        let click = sine(1000.0, 0.5, 0.05, 48_000);
        assert!(measure(&click, (0.0, 0.05)).lufs.is_some_and(|l| l > -15.0));
        assert_eq!(measure(&click, (0.02, 0.02)).lufs, None);
    }
}
