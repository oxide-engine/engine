//! The edits of an audio clip (`docs/audio.md`, "Waveform editor"): trim,
//! fades, normalisation, markers and loop regions.
//!
//! They live in a sidecar file next to the clip in the Content,
//! `<clip>.oxwave` (RON): the clip itself is never touched. The import applies
//! them (crate `oxide_wave`) to the sound the game plays; markers and loop
//! regions reach the game as they are.
//!
//! Positions are in seconds of the **source** file. The game, where the clip
//! starts at the trim, gets them from [`WaveEdit::cues`].

use serde::{Deserialize, Serialize};

/// Extension of the sidecar file.
pub const EXTENSION: &str = "oxwave";

/// The sidecar of a clip: `audio/hit.wav` → `audio/hit.wav.oxwave`.
pub fn edit_path(clip: &str) -> String {
    format!("{clip}.{EXTENSION}")
}

/// The shape of a fade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    /// Constant slope.
    #[default]
    Linear,
    /// Slow at the quiet end, fast at the loud one.
    Exponential,
    /// Fast at the quiet end, slow at the loud one.
    Logarithmic,
    /// An S: slow at both ends.
    Sigmoid,
}

impl FadeCurve {
    pub const ALL: [FadeCurve; 4] = [Self::Linear, Self::Exponential, Self::Logarithmic, Self::Sigmoid];

    pub fn key(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Exponential => "exponential",
            Self::Logarithmic => "logarithmic",
            Self::Sigmoid => "sigmoid",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Exponential => "Exponential",
            Self::Logarithmic => "Logarithmic",
            Self::Sigmoid => "Sigmoid",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|curve| curve.key() == text)
    }

    /// The gain (0..1) at `t` (0 = silent end, 1 = loud end).
    pub fn gain(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        /// How bent the exponential and the logarithm are.
        const BEND: f32 = 4.0;
        match self {
            Self::Linear => t,
            Self::Exponential => ((BEND * t).exp() - 1.0) / (BEND.exp() - 1.0),
            Self::Logarithmic => 1.0 - Self::Exponential.gain(1.0 - t),
            Self::Sigmoid => {
                let s = |x: f32| 1.0 / (1.0 + (-10.0 * (x - 0.5)).exp());
                (s(t) - s(0.0)) / (s(1.0) - s(0.0))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Fade {
    /// Length in seconds; 0 = no fade.
    pub seconds: f64,
    pub curve: FadeCurve,
}

/// What a normalisation measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LoudnessMode {
    /// The highest sample.
    #[default]
    Peak,
    /// The average power.
    Rms,
    /// Perceived loudness (ITU-R BS.1770, integrated and gated).
    Lufs,
}

impl LoudnessMode {
    pub const ALL: [LoudnessMode; 3] = [Self::Peak, Self::Rms, Self::Lufs];

    pub fn key(self) -> &'static str {
        match self {
            Self::Peak => "peak",
            Self::Rms => "rms",
            Self::Lufs => "lufs",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Peak => "Peak",
            Self::Rms => "RMS",
            Self::Lufs => "LUFS",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::Peak | Self::Rms => "dB",
            Self::Lufs => "LUFS",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|mode| mode.key() == text)
    }

    /// The usual target of this measure.
    pub fn default_target(self) -> f32 {
        match self {
            Self::Peak => -1.0,
            Self::Rms => -18.0,
            Self::Lufs => -16.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Normalize {
    pub mode: LoudnessMode,
    /// The level to reach: dB for peak and RMS, LUFS for the loudness.
    pub target: f32,
    /// A quiet clip is never raised by more than this (dB).
    pub max_gain: f32,
}

impl Default for Normalize {
    fn default() -> Self {
        Self { mode: LoudnessMode::Peak, target: -1.0, max_gain: 24.0 }
    }
}

/// A named point of the clip (cue point).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub name: String,
    pub at: f64,
}

/// A named part of the clip that repeats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopRegion {
    pub name: String,
    pub start: f64,
    pub end: f64,
}

/// All the edits of a clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WaveEdit {
    /// Where the clip starts.
    pub trim_start: f64,
    /// Where it ends; `None` = the end of the file.
    pub trim_end: Option<f64>,
    pub fade_in: Fade,
    pub fade_out: Fade,
    pub normalize: Option<Normalize>,
    pub markers: Vec<Marker>,
    pub loops: Vec<LoopRegion>,
    /// The loop region a looping sound repeats; `None` = the whole clip.
    pub play_loop: Option<String>,
}

/// Markers and loop regions as the game sees them: seconds from the start of
/// the trimmed clip.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cues {
    pub markers: Vec<Marker>,
    pub loops: Vec<LoopRegion>,
    /// The region a looping sound repeats.
    pub play_loop: Option<(f64, f64)>,
}

/// The shortest clip a trim leaves and the shortest loop, in seconds.
pub const SHORTEST: f64 = 0.001;

impl WaveEdit {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::from_str(text).map_err(|error| error.to_string())
    }

    pub fn to_ron(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default()).expect("plain data")
    }

    /// No edit at all: the sidecar is not needed.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The samples change (not only markers and loops): the import writes a
    /// new sound.
    pub fn changes_sound(&self) -> bool {
        self.trim_start > 0.0 || self.trim_end.is_some() || self.fade_in.seconds > 0.0 || self.fade_out.seconds > 0.0 || self.normalize.is_some()
    }

    /// The two make the same sound: they differ at most in markers and loops.
    pub fn sounds_like(&self, other: &Self) -> bool {
        let sound = |edit: &Self| (edit.trim_start, edit.trim_end, edit.fade_in, edit.fade_out, edit.normalize);
        sound(self) == sound(other)
    }

    /// The part of the source that is kept, in seconds.
    pub fn range(&self, duration: f64) -> (f64, f64) {
        let end = self.trim_end.unwrap_or(duration).clamp(0.0, duration);
        let start = self.trim_start.clamp(0.0, duration);
        if end - start < SHORTEST { (0.0, duration) } else { (start, end) }
    }

    /// Puts every number in its range for a clip that lasts `duration`
    /// seconds: the trim inside the file, the fades inside the trim, markers
    /// in order, loops with a start before the end, the played loop among
    /// those that exist.
    pub fn tidy(&mut self, duration: f64) {
        let finite = |value: f64, or: f64| if value.is_finite() { value } else { or };
        self.trim_start = finite(self.trim_start, 0.0).max(0.0);
        self.trim_end = self.trim_end.filter(|end| end.is_finite());
        let (start, end) = self.range(duration);
        self.trim_start = start;
        self.trim_end = (duration - end > 1e-6).then_some(end);
        let length = end - start;
        self.fade_in.seconds = finite(self.fade_in.seconds, 0.0).clamp(0.0, length);
        self.fade_out.seconds = finite(self.fade_out.seconds, 0.0).clamp(0.0, length - self.fade_in.seconds);
        if let Some(normalize) = &mut self.normalize {
            normalize.target = if normalize.target.is_finite() { normalize.target.clamp(-60.0, 0.0) } else { normalize.mode.default_target() };
            normalize.max_gain = if normalize.max_gain.is_finite() { normalize.max_gain.clamp(0.0, 60.0) } else { 24.0 };
        }
        self.markers.retain(|marker| marker.at.is_finite());
        for marker in &mut self.markers {
            marker.at = marker.at.clamp(0.0, duration);
        }
        self.markers.sort_by(|a, b| a.at.total_cmp(&b.at));
        for region in &mut self.loops {
            if region.end < region.start {
                std::mem::swap(&mut region.start, &mut region.end);
            }
            region.start = finite(region.start, 0.0).clamp(0.0, duration);
            region.end = finite(region.end, duration).clamp(0.0, duration);
        }
        self.loops.retain(|region| region.end - region.start >= SHORTEST);
        self.loops.sort_by(|a, b| a.start.total_cmp(&b.start));
        if self.play_loop.as_ref().is_some_and(|name| !self.loops.iter().any(|region| region.name == *name)) {
            self.play_loop = None;
        }
    }

    /// A name that no marker (or loop) has yet: `Marker 1`, `Marker 2`…
    pub fn free_name<'a>(taken: impl Iterator<Item = &'a str> + Clone, stem: &str) -> String {
        (1..).map(|n| format!("{stem} {n}")).find(|name| !taken.clone().any(|other| other == name)).expect("endless")
    }

    /// Markers and loops for the game: what the trim cut away is dropped, a
    /// loop across the cut is shortened.
    pub fn cues(&self, duration: f64) -> Cues {
        let (start, end) = self.range(duration);
        let markers = self
            .markers
            .iter()
            .filter(|marker| marker.at >= start && marker.at <= end)
            .map(|marker| Marker { name: marker.name.clone(), at: marker.at - start })
            .collect();
        let loops: Vec<LoopRegion> = self
            .loops
            .iter()
            .map(|region| LoopRegion { name: region.name.clone(), start: region.start.max(start) - start, end: region.end.min(end) - start })
            .filter(|region| region.end - region.start >= SHORTEST)
            .collect();
        let play_loop = self.play_loop.as_ref().and_then(|name| loops.iter().find(|region| region.name == *name)).map(|r| (r.start, r.end));
        Cues { markers, loops, play_loop }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_go_from_silence_to_full_and_bend_the_right_way() {
        for curve in FadeCurve::ALL {
            assert!(curve.gain(0.0).abs() < 1e-5 && (curve.gain(1.0) - 1.0).abs() < 1e-5, "{curve:?}");
            for i in 0..100 {
                assert!(curve.gain(i as f32 / 100.0) <= curve.gain((i + 1) as f32 / 100.0), "{curve:?}");
            }
            assert_eq!(FadeCurve::parse(curve.key()), Some(curve));
        }
        assert!(FadeCurve::Exponential.gain(0.5) < 0.2);
        assert!(FadeCurve::Logarithmic.gain(0.5) > 0.8);
        assert!((FadeCurve::Sigmoid.gain(0.5) - 0.5).abs() < 1e-4 && FadeCurve::Sigmoid.gain(0.2) < 0.1);
    }

    #[test]
    fn tidy_keeps_everything_inside_the_clip() {
        let mut edit = WaveEdit {
            trim_start: 1.0,
            trim_end: Some(99.0),
            fade_in: Fade { seconds: 3.0, ..Default::default() },
            fade_out: Fade { seconds: 8.0, ..Default::default() },
            markers: vec![Marker { name: "b".into(), at: 12.0 }, Marker { name: "a".into(), at: 2.0 }],
            loops: vec![LoopRegion { name: "x".into(), start: 6.0, end: 4.0 }, LoopRegion { name: "nothing".into(), start: 3.0, end: 3.0 }],
            play_loop: Some("nothing".into()),
            ..Default::default()
        };
        edit.tidy(10.0);
        assert_eq!((edit.trim_start, edit.trim_end), (1.0, None));
        assert_eq!((edit.fade_in.seconds, edit.fade_out.seconds), (3.0, 6.0));
        assert_eq!(edit.markers.iter().map(|m| m.at).collect::<Vec<_>>(), [2.0, 10.0]);
        assert_eq!(edit.loops, [LoopRegion { name: "x".into(), start: 4.0, end: 6.0 }]);
        assert_eq!(edit.play_loop, None);
        assert_eq!(WaveEdit::from_ron(&edit.to_ron()).unwrap(), edit);
    }

    #[test]
    fn cues_count_from_the_trim() {
        let edit = WaveEdit {
            trim_start: 2.0,
            trim_end: Some(8.0),
            markers: vec![Marker { name: "before".into(), at: 1.0 }, Marker { name: "hit".into(), at: 3.0 }],
            loops: vec![LoopRegion { name: "main".into(), start: 1.0, end: 5.0 }, LoopRegion { name: "gone".into(), start: 8.5, end: 9.0 }],
            play_loop: Some("main".into()),
            ..Default::default()
        };
        let cues = edit.cues(10.0);
        assert_eq!(cues.markers, [Marker { name: "hit".into(), at: 1.0 }]);
        assert_eq!(cues.loops, [LoopRegion { name: "main".into(), start: 0.0, end: 3.0 }]);
        assert_eq!(cues.play_loop, Some((0.0, 3.0)));
    }

    #[test]
    fn a_whole_file_needs_no_sidecar() {
        let mut edit = WaveEdit { trim_end: Some(10.0), ..Default::default() };
        edit.tidy(10.0);
        assert!(edit.is_empty() && !edit.changes_sound());
        assert_eq!(WaveEdit::free_name(["Marker 1", "Marker 3"].into_iter(), "Marker"), "Marker 2");
    }
}
