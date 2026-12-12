//! The edits applied to the samples.

use crate::measure::{Measures, measure};
use oxide_protocol::wave::{LoudnessMode, WaveEdit};
use crate::sound::Sound;
use crate::from_db;

/// The highest peak a normalisation leaves, a hair below full scale.
pub const CEILING_DB: f32 = -0.1;

/// What kept a normalisation from reaching its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GainLimit {
    /// The maximum gain of the settings.
    MaxGain,
    /// More gain would clip the loudest sample.
    Clipping,
}

/// The gain of a normalisation.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Gain {
    pub db: f32,
    pub limited: Option<GainLimit>,
}

/// The gain that the normalisation of `edit` asks for a clip with these
/// measures (taken on the trimmed part, before the fades).
pub fn gain(edit: &WaveEdit, measures: &Measures) -> Gain {
    let Some(normalize) = &edit.normalize else { return Gain::default() };
    let level = match normalize.mode {
        LoudnessMode::Peak => Some(measures.peak_db),
        LoudnessMode::Rms => Some(measures.rms_db),
        LoudnessMode::Lufs => measures.lufs,
    };
    // Silence stays silence.
    let Some(level) = level.filter(|_| measures.peak_db > -120.0) else { return Gain::default() };
    let mut gain = Gain { db: normalize.target - level, limited: None };
    if gain.db > normalize.max_gain {
        gain = Gain { db: normalize.max_gain, limited: Some(GainLimit::MaxGain) };
    }
    if gain.db > CEILING_DB - measures.peak_db {
        gain = Gain { db: CEILING_DB - measures.peak_db, limited: Some(GainLimit::Clipping) };
    }
    gain
}

/// The clip as the game plays it: trimmed, normalised, with its fades.
pub fn render(sound: &Sound, edit: &WaveEdit) -> Sound {
    let range = edit.range(sound.duration());
    let part = sound.part(range);
    let gain = if edit.normalize.is_some() { from_db(gain(edit, &measure(sound, range)).db) } else { 1.0 };
    let mut frames: Vec<[f32; 2]> = part.iter().map(|frame| frame.map(|sample| sample * gain)).collect();
    let count = |seconds: f64| ((seconds * f64::from(sound.sample_rate)).round() as usize).min(frames.len());
    let (rise, fall) = (count(edit.fade_in.seconds), count(edit.fade_out.seconds));
    for (index, frame) in frames.iter_mut().take(rise).enumerate() {
        let gain = edit.fade_in.curve.gain(index as f32 / rise as f32);
        *frame = frame.map(|sample| sample * gain);
    }
    for (index, frame) in frames.iter_mut().rev().take(fall).enumerate() {
        let gain = edit.fade_out.curve.gain(index as f32 / fall as f32);
        *frame = frame.map(|sample| sample * gain);
    }
    Sound { frames, sample_rate: sound.sample_rate, mono: sound.mono }
}

/// The gain of the edits (normalisation and fades) at a time of the source, as
/// a factor: what the editor draws over the waveform. 0 outside the trim.
pub fn envelope(edit: &WaveEdit, gain: Gain, duration: f64, seconds: f64) -> f32 {
    let (start, end) = edit.range(duration);
    if seconds < start || seconds > end {
        return 0.0;
    }
    let mut factor = from_db(gain.db);
    if edit.fade_in.seconds > 0.0 {
        factor *= edit.fade_in.curve.gain(((seconds - start) / edit.fade_in.seconds) as f32);
    }
    if edit.fade_out.seconds > 0.0 {
        factor *= edit.fade_out.curve.gain(((end - seconds) / edit.fade_out.seconds) as f32);
    }
    factor
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::wave::{Fade, FadeCurve, Normalize};
    use crate::sound::sine;

    fn normalized(mode: LoudnessMode, target: f32, max_gain: f32) -> WaveEdit {
        WaveEdit { normalize: Some(Normalize { mode, target, max_gain }), ..Default::default() }
    }

    #[test]
    fn normalisation_reaches_its_target_in_every_measure() {
        let tone = sine(1000.0, crate::from_db(-30.0), 2.0, 48_000);
        let after = |edit: &WaveEdit| measure(&render(&tone, edit), (0.0, 2.0));
        assert!((after(&normalized(LoudnessMode::Peak, -1.0, 60.0)).peak_db + 1.0).abs() < 0.01);
        assert!((after(&normalized(LoudnessMode::Rms, -18.0, 60.0)).rms_db + 18.0).abs() < 0.01);
        assert!((after(&normalized(LoudnessMode::Lufs, -16.0, 60.0)).lufs.unwrap() + 16.0).abs() < 0.05);
    }

    #[test]
    fn gain_stops_at_its_limit_and_before_clipping() {
        let tone = sine(1000.0, crate::from_db(-30.0), 1.0, 48_000);
        let measures = measure(&tone, (0.0, 1.0));
        assert_eq!(gain(&normalized(LoudnessMode::Peak, -1.0, 6.0), &measures), Gain { db: 6.0, limited: Some(GainLimit::MaxGain) });
        let loud = gain(&normalized(LoudnessMode::Rms, 0.0, 60.0), &measures);
        assert_eq!(loud.limited, Some(GainLimit::Clipping));
        let rendered = measure(&render(&tone, &normalized(LoudnessMode::Rms, 0.0, 60.0)), (0.0, 1.0));
        assert!((rendered.peak_db - CEILING_DB).abs() < 0.01 && rendered.clipped == 0);
        let silence = Sound::new(vec![[0.0; 2]; 4800], 48_000);
        assert_eq!(gain(&normalized(LoudnessMode::Peak, -1.0, 24.0), &measure(&silence, (0.0, 0.1))), Gain::default());
    }

    #[test]
    fn trim_and_fades_shape_the_samples() {
        let flat = Sound::new(vec![[1.0, 0.5]; 1000], 1000);
        let edit = WaveEdit {
            trim_start: 0.1,
            trim_end: Some(0.6),
            fade_in: Fade { seconds: 0.1, curve: FadeCurve::Linear },
            fade_out: Fade { seconds: 0.2, curve: FadeCurve::Linear },
            ..Default::default()
        };
        let out = render(&flat, &edit);
        assert_eq!(out.frames.len(), 500);
        assert_eq!(out.frames[0], [0.0, 0.0]);
        assert!((out.frames[50][0] - 0.5).abs() < 1e-6 && (out.frames[50][1] - 0.25).abs() < 1e-6);
        assert_eq!(out.frames[200], [1.0, 0.5]);
        assert!((out.frames[400][0] - 0.495).abs() < 1e-3);
        assert_eq!(out.frames[499], [0.0, 0.0]);
        // The line the editor draws says the same.
        assert!((envelope(&edit, Gain::default(), 1.0, 0.15) - 0.5).abs() < 1e-6);
        assert_eq!(envelope(&edit, Gain::default(), 1.0, 0.05), 0.0);
    }
}
