//! Non-destructive editing of audio clips (`docs/audio.md`, "Waveform
//! editor"): decoding to samples, measures (peak, RMS, LUFS), the edits of a
//! `.oxwave` sidecar applied to the samples, the picture of the waveform and
//! WAV files with markers and loops.
//!
//! No Bevy and no audio output: the import, the editor and the CLI use it.

pub mod measure;
pub mod peaks;
pub mod render;
pub mod sidecar;
pub mod sound;
pub mod wav;

pub use measure::{Measures, measure};
pub use peaks::Peaks;
pub use render::{Gain, GainLimit, gain, render};
pub use sound::Sound;

/// Amplitude to decibels; silence is -144 dB (the floor of 24-bit audio).
pub fn to_db(amplitude: f32) -> f32 {
    20.0 * amplitude.max(6.3e-8).log10()
}

pub fn from_db(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
}
