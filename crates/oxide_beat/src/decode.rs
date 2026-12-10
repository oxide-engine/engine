//! Decoding a whole track to mono samples (OGG Vorbis, WAV, FLAC, MP3: the
//! formats the game plays).

use std::io::Cursor;

use anyhow::Context;
use kira::sound::static_sound::StaticSoundData;

/// A decoded track, mixed to mono.
#[derive(Clone, Debug, Default)]
pub struct Audio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

impl Audio {
    pub fn duration(&self) -> f64 {
        if self.sample_rate == 0 { 0.0 } else { self.samples.len() as f64 / f64::from(self.sample_rate) }
    }
}

/// Decodes the bytes of an audio file.
pub fn decode(bytes: &[u8]) -> anyhow::Result<Audio> {
    let data = StaticSoundData::from_cursor(Cursor::new(bytes.to_vec())).context("cannot decode the audio")?;
    let samples = data.frames.iter().map(|frame| (frame.left + frame.right) * 0.5).collect();
    Ok(Audio { samples, sample_rate: data.sample_rate })
}
