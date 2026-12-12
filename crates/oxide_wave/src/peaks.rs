//! The picture of a waveform at any zoom.

use crate::sound::Sound;

/// Frames in one bucket.
const BUCKET: usize = 128;

/// One column of the picture: lowest and highest sample and RMS.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Column {
    pub low: f32,
    pub high: f32,
    pub rms: f32,
}

#[derive(Clone, Copy)]
struct Bucket {
    low: f32,
    high: f32,
    power: f32,
}

/// Lowest, highest and power of every [`BUCKET`] frames of each channel, so a
/// column of a long track does not read all its samples.
pub struct Peaks {
    channels: Vec<Vec<Bucket>>,
}

fn bucket(samples: impl Iterator<Item = f32>) -> Option<Bucket> {
    let (mut low, mut high, mut power, mut count) = (f32::MAX, f32::MIN, 0.0f32, 0usize);
    for sample in samples {
        low = low.min(sample);
        high = high.max(sample);
        power += sample * sample;
        count += 1;
    }
    (count > 0).then(|| Bucket { low, high, power: power / count as f32 })
}

impl Peaks {
    pub fn new(sound: &Sound) -> Self {
        let channels = (0..sound.channels())
            .map(|channel| sound.frames.chunks(BUCKET).filter_map(|chunk| bucket(chunk.iter().map(|frame| frame[channel]))).collect())
            .collect();
        Self { channels }
    }

    pub fn channels(&self) -> usize {
        self.channels.len()
    }

    /// `count` columns of a channel for the frames from `start` to `end`
    /// (fractions allowed, outside the clip the columns are empty).
    pub fn columns(&self, sound: &Sound, channel: usize, start: f64, end: f64, count: usize) -> Vec<Column> {
        let Some(buckets) = self.channels.get(channel) else { return Vec::new() };
        let width = (end - start) / count.max(1) as f64;
        (0..count)
            .map(|index| {
                let from = start + width * index as f64;
                let to = from + width;
                if to <= 0.0 || from >= sound.frames.len() as f64 {
                    return Column::default();
                }
                let from = from.max(0.0) as usize;
                let to = (to.ceil() as usize).clamp(from + 1, sound.frames.len());
                let found = if width >= (BUCKET * 4) as f64 {
                    buckets[from / BUCKET..to.div_ceil(BUCKET).min(buckets.len())].iter().copied().reduce(|a, b| Bucket {
                        low: a.low.min(b.low),
                        high: a.high.max(b.high),
                        power: a.power.max(b.power),
                    })
                } else {
                    bucket(sound.frames[from..to].iter().map(|frame| frame[channel]))
                };
                found.map_or(Column::default(), |b| Column { low: b.low, high: b.high, rms: b.power.sqrt() })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::sine;

    #[test]
    fn far_and_near_pictures_agree() {
        let tone = sine(200.0, 0.5, 4.0, 48_000);
        let peaks = Peaks::new(&tone);
        assert_eq!(peaks.channels(), 1);
        for (start, end) in [(0.0, 192_000.0), (1000.0, 60_000.0), (0.0, 9600.0)] {
            for column in peaks.columns(&tone, 0, start, end, 20) {
                assert!((column.high - 0.5).abs() < 0.01 && (column.low + 0.5).abs() < 0.01, "{column:?}");
            }
        }
        // Past the end there is nothing to draw.
        assert_eq!(*peaks.columns(&tone, 0, 0.0, 400_000.0, 10).last().unwrap(), Column::default());
        assert_eq!(peaks.columns(&tone, 0, 100.0, 110.0, 40).len(), 40);
    }
}
