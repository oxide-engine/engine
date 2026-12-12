//! A decoded clip.

use std::io::Cursor;

use anyhow::Context;
use kira::sound::static_sound::StaticSoundData;

/// The samples of a clip, one `[left, right]` per frame. A mono clip has the
/// same sample twice.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sound {
    pub frames: Vec<[f32; 2]>,
    pub sample_rate: u32,
    pub mono: bool,
}

impl Sound {
    pub fn new(frames: Vec<[f32; 2]>, sample_rate: u32) -> Self {
        let mono = frames.iter().all(|[left, right]| left == right);
        Self { frames, sample_rate, mono }
    }

    /// Decodes the bytes of an audio file (OGG Vorbis, WAV, FLAC, MP3: the
    /// formats the game plays).
    pub fn decode(bytes: &[u8]) -> anyhow::Result<Self> {
        let data = StaticSoundData::from_cursor(Cursor::new(bytes.to_vec())).context("cannot decode the audio")?;
        anyhow::ensure!(data.sample_rate > 0 && !data.frames.is_empty(), "the file has no audio");
        Ok(Self::new(data.frames.iter().map(|frame| [frame.left, frame.right]).collect(), data.sample_rate))
    }

    pub fn duration(&self) -> f64 {
        if self.sample_rate == 0 { 0.0 } else { self.frames.len() as f64 / f64::from(self.sample_rate) }
    }

    pub fn channels(&self) -> usize {
        if self.mono { 1 } else { 2 }
    }

    /// The frame at a time, inside the clip (its length for the very end).
    pub fn frame_at(&self, seconds: f64) -> usize {
        ((seconds * f64::from(self.sample_rate)).round().max(0.0) as usize).min(self.frames.len())
    }

    pub fn seconds_of(&self, frame: usize) -> f64 {
        frame as f64 / f64::from(self.sample_rate.max(1))
    }

    /// The frames between two times.
    pub fn part(&self, range: (f64, f64)) -> &[[f32; 2]] {
        let (start, end) = (self.frame_at(range.0), self.frame_at(range.1));
        &self.frames[start..end.max(start)]
    }

    /// The zero crossing nearest to `seconds`, at most `within` seconds away:
    /// a cut there does not click. Looks at the mix of the channels.
    pub fn nearest_zero(&self, seconds: f64, within: f64) -> Option<f64> {
        let centre = self.frame_at(seconds);
        let reach = (within * f64::from(self.sample_rate)).round() as usize;
        (0..=reach)
            .flat_map(|offset| [centre.checked_sub(offset), centre.checked_add(offset)])
            .flatten()
            .find(|&frame| self.crosses_zero(frame))
            .map(|frame| self.seconds_of(frame))
    }

    /// The wave changes sign between the frame before this one and this one.
    pub fn crosses_zero(&self, frame: usize) -> bool {
        if frame == 0 || frame >= self.frames.len() {
            return frame == 0 || frame == self.frames.len();
        }
        let mix = |index: usize| self.frames[index][0] + self.frames[index][1];
        let (before, now) = (mix(frame - 1), mix(frame));
        now == 0.0 || (before < 0.0) != (now < 0.0)
    }
}

#[cfg(test)]
pub(crate) fn sine(frequency: f32, amplitude: f32, seconds: f32, sample_rate: u32) -> Sound {
    let frames = (0..(seconds * sample_rate as f32) as usize)
        .map(|i| [(i as f32 * frequency * std::f32::consts::TAU / sample_rate as f32).sin() * amplitude; 2])
        .collect();
    Sound::new(frames, sample_rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_zero_is_where_the_sine_crosses() {
        let sound = sine(100.0, 0.5, 1.0, 48_000);
        // A 100 Hz sine crosses every 5 ms.
        let zero = sound.nearest_zero(0.1061, 0.01).unwrap();
        assert!((zero - 0.105).abs() < 1.0 / 24_000.0, "{zero}");
        assert_eq!(sound.nearest_zero(0.1025, 0.001), None);
        assert_eq!(sound.nearest_zero(0.0, 0.0), Some(0.0));
    }
}
