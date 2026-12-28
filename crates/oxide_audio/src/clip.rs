//! Audio clips: `.ogg`, `.wav`, `.flac`, `.mp3` of the Content.
//!
//! The loader runs in Bevy's asset threads: short sounds are decoded
//! there once and for all (then playing them only costs copying an `Arc`), long
//! ones (music) stay compressed in memory and are decoded in streaming
//! in kira's decoding thread while they play. A browser has no such thread: there
//! the long ones are decoded whole too.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::prelude::*;
use kira::sound::{EndPosition, FromFileError, Region};
use kira::sound::static_sound::StaticSoundData;
#[cfg(not(target_arch = "wasm32"))]
use kira::sound::streaming::StreamingSoundData;
use oxide_protocol::wave::{Cues, Marker, WaveEdit};

/// Above this (compressed) size the clip plays in streaming.
pub const STREAM_ABOVE_BYTES: usize = 1 << 20;

/// Extensions of the clips (the same as `AssetKind::Audio`).
pub const EXTENSIONS: &[&str] = &["ogg", "wav", "flac", "mp3"];

#[derive(Asset, TypePath, Clone)]
pub struct AudioClip {
    pub(crate) data: ClipData,
    pub duration: Duration,
    pub sample_rate: u32,
    pub channels: u16,
    /// The offline analysis of the track (`<clip>.oxbeat`, written by the
    /// import), read with the clip; `None` for clips without one.
    pub analysis: Option<Arc<oxide_protocol::track::TrackAnalysis>>,
    /// Markers and loop regions of the waveform editor (`<clip>.oxwave`), in
    /// seconds from the start of the clip.
    pub cues: Option<Arc<Cues>>,
}

#[derive(Clone)]
pub(crate) enum ClipData {
    Static(StaticSoundData),
    #[cfg(not(target_arch = "wasm32"))]
    Streaming(Arc<[u8]>),
}

impl AudioClip {
    pub fn is_streaming(&self) -> bool {
        !matches!(self.data, ClipData::Static(_))
    }

    /// The markers of the clip, in order of time.
    pub fn markers(&self) -> &[Marker] {
        self.cues.as_ref().map_or(&[], |cues| &cues.markers)
    }

    /// The seconds a looping sound repeats: the region chosen in the waveform
    /// editor, else the whole clip.
    pub fn loop_range(&self) -> (f64, f64) {
        self.play_loop().unwrap_or((0.0, self.duration.as_secs_f64()))
    }

    fn play_loop(&self) -> Option<(f64, f64)> {
        self.cues.as_ref()?.play_loop
    }

    /// [`Self::loop_range`] for kira; a whole clip ends at its last sample.
    pub(crate) fn looped(&self) -> Region {
        match self.play_loop() {
            Some((start, end)) => Region { start: start.into(), end: EndPosition::Custom(end.into()) },
            None => Region { start: 0.0.into(), end: EndPosition::EndOfAudio },
        }
    }

    /// Decodes a clip from memory (the same work as the loader).
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, FromFileError> {
        let bytes: Arc<[u8]> = bytes.into();
        #[cfg(not(target_arch = "wasm32"))]
        if bytes.len() > STREAM_ABOVE_BYTES {
            let probe = StreamingSoundData::from_cursor(Cursor::new(bytes.clone()))?;
            return Ok(Self { duration: probe.duration(), sample_rate: 0, channels: 2, data: ClipData::Streaming(bytes), analysis: None, cues: None });
        }
        let data = StaticSoundData::from_cursor(Cursor::new(bytes))?;
        Ok(Self { duration: data.duration(), sample_rate: data.sample_rate, channels: 2, data: ClipData::Static(data), analysis: None, cues: None })
    }

    /// A generated clip (tests, procedural sounds): stereo samples.
    pub fn from_frames(sample_rate: u32, frames: Vec<kira::Frame>) -> Self {
        let data = StaticSoundData {
            sample_rate,
            frames: frames.into(),
            settings: Default::default(),
            slice: None,
        };
        Self { duration: data.duration(), sample_rate, channels: 2, data: ClipData::Static(data), analysis: None, cues: None }
    }
}

#[derive(Default, TypePath)]
pub struct AudioClipLoader;

#[derive(Debug)]
pub struct ClipLoadError(pub String);

impl std::fmt::Display for ClipLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ClipLoadError {}

impl AssetLoader for AudioClipLoader {
    type Asset = AudioClip;
    type Settings = ();
    type Error = ClipLoadError;

    async fn load(&self, reader: &mut dyn Reader, _: &(), context: &mut LoadContext<'_>) -> Result<AudioClip, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.map_err(|err| ClipLoadError(err.to_string()))?;
        let mut clip = AudioClip::from_bytes(bytes).map_err(|err| ClipLoadError(format!("cannot decode audio: {err}")))?;
        // The analysis next to the track, if the import wrote one.
        let path = oxide_protocol::track::analysis_path(&context.path().path().to_string_lossy().replace('\\', "/"));
        if let Ok(bytes) = context.read_asset_bytes(path.clone()).await {
            match std::str::from_utf8(&bytes).map_err(|e| e.to_string()).and_then(oxide_protocol::track::TrackAnalysis::from_ron) {
                Ok(analysis) => clip.analysis = Some(Arc::new(analysis)),
                Err(err) => warn!("{path}: {err}"),
            }
        }
        // Markers and loop regions, if the clip has any.
        let path = oxide_protocol::wave::edit_path(&context.path().path().to_string_lossy().replace('\\', "/"));
        if let Ok(bytes) = context.read_asset_bytes(path.clone()).await {
            match std::str::from_utf8(&bytes).map_err(|e| e.to_string()).and_then(WaveEdit::from_ron) {
                Ok(edit) => clip.cues = Some(Arc::new(edit.cues(clip.duration.as_secs_f64()))),
                Err(err) => warn!("{path}: {err}"),
            }
        }
        Ok(clip)
    }

    fn extensions(&self) -> &[&str] {
        EXTENSIONS
    }
}

/// A 16-bit stereo PCM WAV in memory: for tests and for the template's
/// generated sounds.
pub fn encode_wav(sample_rate: u32, frames: &[kira::Frame]) -> Vec<u8> {
    let data_len = (frames.len() * 4) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // channels
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for frame in frames {
        for sample in [frame.left, frame.right] {
            out.extend_from_slice(&((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_decodes() {
        let frames: Vec<kira::Frame> =
            (0..4800).map(|i| { let s = (i as f32 * 0.05).sin() * 0.5; kira::Frame { left: s, right: s } }).collect();
        let clip = AudioClip::from_bytes(encode_wav(48_000, &frames)).unwrap();
        assert!(!clip.is_streaming());
        assert_eq!(clip.sample_rate, 48_000);
        assert!((clip.duration.as_secs_f32() - 0.1).abs() < 0.001);
    }
}
