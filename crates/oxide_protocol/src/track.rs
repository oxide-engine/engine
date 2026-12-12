//! The offline analysis of a music track (`docs/live.md`, "Track analysis"):
//! tempo, beat grid, downbeats, an energy curve and the sections (intro,
//! build-up, drop, break, outro).
//!
//! It lives in a sidecar file next to the track in the Content,
//! `<track>.oxbeat` (RON), written by the import (crate `oxide_beat`) and
//! read by the game's music player, the editor's track timeline and the CLI.
//! The file has two halves:
//!
//! - `detected`: what the analysis found, rewritten whenever the track
//!   changes (or on a forced reimport / `track.analyze`);
//! - `manual`: corrections by hand (tempo, grid, downbeat, sections). They
//!   win over `detected` and survive every re-analysis.
//!
//! Positions are in seconds of the track; sections start on bars counted
//! from the first downbeat (bar 0).

use serde::{Deserialize, Serialize};

/// Extension of the sidecar file.
pub const EXTENSION: &str = "oxbeat";
/// Version of the analysis: a file written by another version is analysed again.
pub const ANALYSIS_VERSION: u32 = 1;

/// The sidecar of a track: `audio/song.ogg` → `audio/song.ogg.oxbeat`.
pub fn analysis_path(track: &str) -> String {
    format!("{track}.{EXTENSION}")
}

/// What kind of part of the track a section is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind {
    #[default]
    Intro,
    /// The build-up before a drop: rising noise, risers, snare rolls.
    Build,
    /// The full energy (kick and bass) back after a build or a break.
    Drop,
    /// A calmer part between drops (breakdown).
    Break,
    Outro,
}

impl SectionKind {
    pub const ALL: [SectionKind; 5] = [Self::Intro, Self::Build, Self::Drop, Self::Break, Self::Outro];

    /// The number Tarsia patches read (`track.section()`): Intro 0, Build 1,
    /// Drop 2, Break 3, Outro 4.
    pub fn index(self) -> u32 {
        match self {
            Self::Intro => 0,
            Self::Build => 1,
            Self::Drop => 2,
            Self::Break => 3,
            Self::Outro => 4,
        }
    }

    pub fn from_index(index: u32) -> Option<Self> {
        Self::ALL.get(index as usize).copied()
    }

    /// `intro`, `build`, `drop`, `break`, `outro`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Intro => "intro",
            Self::Build => "build",
            Self::Drop => "drop",
            Self::Break => "break",
            Self::Outro => "outro",
        }
    }

    /// Accepts the key, the name with a capital and `buildup` / `breakdown`.
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text.trim().to_ascii_lowercase().replace(['-', '_', ' '], "").as_str() {
            "intro" => Self::Intro,
            "build" | "buildup" => Self::Build,
            "drop" => Self::Drop,
            "break" | "breakdown" => Self::Break,
            "outro" => Self::Outro,
            _ => return None,
        })
    }

    /// English name for people (`Build-up`, …).
    pub fn label(self) -> &'static str {
        match self {
            Self::Intro => "Intro",
            Self::Build => "Build-up",
            Self::Drop => "Drop",
            Self::Break => "Break",
            Self::Outro => "Outro",
        }
    }
}

/// A section starts on a bar (from the first downbeat, bar 0) and lasts
/// until the next one (or the end of the track).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    pub bar: u32,
    pub kind: SectionKind,
}

/// The beat grid: constant tempo, the first beat and which beat is the first
/// downbeat.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BeatGrid {
    pub bpm: f64,
    /// Seconds of the first beat of the grid (from a hair before the start,
    /// -15 ms, to one beat).
    pub first_beat: f64,
    /// Which beat of the grid is the first downbeat (0..beats_per_bar).
    pub downbeat: u32,
    pub beats_per_bar: u32,
}

impl Default for BeatGrid {
    fn default() -> Self {
        Self { bpm: 120.0, first_beat: 0.0, downbeat: 0, beats_per_bar: 4 }
    }
}

impl BeatGrid {
    pub fn seconds_per_beat(&self) -> f64 {
        60.0 / self.bpm.clamp(20.0, 400.0)
    }

    pub fn seconds_per_bar(&self) -> f64 {
        self.seconds_per_beat() * f64::from(self.beats_per_bar.max(1))
    }

    /// Seconds of the first downbeat: bar 0, beat 0 of the track.
    pub fn first_downbeat(&self) -> f64 {
        self.first_beat + f64::from(self.downbeat) * self.seconds_per_beat()
    }

    /// Position in beats from the first downbeat (negative before it).
    pub fn beats_at(&self, seconds: f64) -> f64 {
        (seconds - self.first_downbeat()) / self.seconds_per_beat()
    }

    /// Seconds of a position in beats from the first downbeat.
    pub fn seconds_at(&self, beats: f64) -> f64 {
        self.first_downbeat() + beats * self.seconds_per_beat()
    }

    /// Seconds where a bar starts.
    pub fn bar_time(&self, bar: f64) -> f64 {
        self.seconds_at(bar * f64::from(self.beats_per_bar.max(1)))
    }

    /// Bars that start inside a track of `duration` seconds.
    pub fn bar_count(&self, duration: f64) -> u32 {
        (((duration - self.first_downbeat()) / self.seconds_per_bar()).ceil().max(0.0)) as u32
    }
}

/// What the analysis found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Detected {
    pub grid: BeatGrid,
    /// 0..1: how strongly the onsets follow the grid.
    #[serde(default)]
    pub tempo_confidence: f32,
    /// 0..1: how clearly one beat of the bar stands out as the downbeat.
    #[serde(default)]
    pub downbeat_confidence: f32,
    /// Loudness of every beat of the grid (from the first beat), 0..1.
    #[serde(default)]
    pub energy: Vec<f32>,
    pub sections: Vec<Section>,
}

/// Corrections by hand: each one, when present, replaces what was detected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Manual {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bpm: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_beat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub downbeat: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<Section>>,
}

impl Manual {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

/// The `.oxbeat` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TrackAnalysis {
    /// [`ANALYSIS_VERSION`] of the analysis that wrote `detected`.
    pub version: u32,
    /// Hash of the track the analysis was made on (blake3, hex).
    pub source_hash: String,
    /// Seconds.
    pub duration: f64,
    pub detected: Detected,
    #[serde(default)]
    pub manual: Manual,
}

/// A section with its time span, as the game and the timeline use it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SectionSpan {
    pub index: u32,
    pub kind: SectionKind,
    pub bar: u32,
    /// Seconds (the first section starts at 0, before the first downbeat).
    pub start: f64,
    pub end: f64,
}

impl TrackAnalysis {
    pub fn from_ron(text: &str) -> Result<Self, String> {
        ron::from_str(text).map_err(|e| e.to_string())
    }

    pub fn to_ron(&self) -> String {
        let config = ron::ser::PrettyConfig::new().depth_limit(3).compact_arrays(true);
        ron::ser::to_string_pretty(self, config).unwrap_or_default()
    }

    /// The grid with the manual corrections.
    pub fn grid(&self) -> BeatGrid {
        let mut grid = self.detected.grid;
        if let Some(bpm) = self.manual.bpm.filter(|bpm| bpm.is_finite() && *bpm > 0.0) {
            grid.bpm = bpm;
        }
        if let Some(first) = self.manual.first_beat.filter(|t| t.is_finite()) {
            grid.first_beat = first;
        }
        if let Some(downbeat) = self.manual.downbeat {
            grid.downbeat = downbeat % grid.beats_per_bar.max(1);
        }
        grid
    }

    /// The sections with the manual corrections, sorted, starting at bar 0.
    pub fn sections(&self) -> Vec<Section> {
        let mut sections = self.manual.sections.clone().unwrap_or_else(|| self.detected.sections.clone());
        sections.sort_by_key(|section| section.bar);
        sections.dedup_by_key(|section| section.bar);
        if let Some(first) = sections.first_mut() {
            first.bar = 0;
        }
        sections
    }

    /// Whether anything was corrected by hand.
    pub fn has_manual(&self) -> bool {
        !self.manual.is_empty()
    }

    /// The sections with their time spans.
    pub fn spans(&self) -> Vec<SectionSpan> {
        let grid = self.grid();
        let sections = self.sections();
        let duration = self.duration.max(0.0);
        sections
            .iter()
            .enumerate()
            .map(|(i, section)| {
                let start = if i == 0 { 0.0 } else { grid.bar_time(f64::from(section.bar)).clamp(0.0, duration) };
                let end = sections.get(i + 1).map_or(duration, |next| grid.bar_time(f64::from(next.bar)).clamp(0.0, duration));
                SectionSpan { index: i as u32, kind: section.kind, bar: section.bar, start, end: end.max(start) }
            })
            .collect()
    }

    /// The energy (0..1) at a time, interpolated between beats.
    pub fn energy_at(&self, seconds: f64) -> f32 {
        let energy = &self.detected.energy;
        if energy.is_empty() {
            return 0.0;
        }
        let grid = self.detected.grid;
        let beat = ((seconds - grid.first_beat) / grid.seconds_per_beat()).max(0.0);
        let i = (beat.floor() as usize).min(energy.len() - 1);
        let j = (i + 1).min(energy.len() - 1);
        let t = (beat - beat.floor()) as f32;
        energy[i] + (energy[j] - energy[i]) * t.clamp(0.0, 1.0)
    }

    /// The analysis of the part between `start` and `end` seconds, for a track
    /// cut in the waveform editor: the grid starts at the cut, bars and
    /// sections are counted from the first downbeat that is left. The
    /// corrections by hand become part of it.
    pub fn trimmed(&self, start: f64, end: f64) -> Self {
        let grid = self.grid();
        let beat = grid.seconds_per_beat();
        let per_bar = i64::from(grid.beats_per_bar.max(1));
        let duration = (end - start).max(0.0);
        let first = grid.first_beat - start;
        // The grid starts from a hair before the cut.
        let dropped = ((-0.015 - first) / beat).ceil().max(0.0) as i64;
        let downbeat = (i64::from(grid.downbeat) - dropped).rem_euclid(per_bar);
        let bars = ((dropped + downbeat - i64::from(grid.downbeat)) / per_bar).max(0) as u32;
        let new = BeatGrid { first_beat: first + dropped as f64 * beat, downbeat: downbeat as u32, ..grid };
        let mut sections: Vec<Section> = Vec::new();
        for section in self.sections() {
            let section = Section { bar: section.bar.saturating_sub(bars), ..section };
            if section.bar == 0 {
                // Of those before the cut only the last one is still heard.
                sections.clear();
            }
            if section.bar == 0 || new.bar_time(f64::from(section.bar)) < duration {
                sections.push(section);
            }
        }
        let beats = (((duration - new.first_beat) / beat).ceil().max(0.0)) as usize;
        let energy = (0..beats).map(|i| self.energy_at(start + new.first_beat + i as f64 * beat)).collect();
        Self {
            version: self.version,
            source_hash: self.source_hash.clone(),
            duration,
            detected: Detected { grid: new, energy, sections, ..self.detected },
            manual: Manual::default(),
        }
    }

    /// Where a time falls in the structure.
    pub fn position(&self, seconds: f64) -> TrackPosition {
        let grid = self.grid();
        let spans = self.spans();
        let beats = grid.beats_at(seconds);
        let bpb = f64::from(grid.beats_per_bar.max(1));
        let mut position = TrackPosition {
            seconds,
            beats,
            bar: (beats / bpb).floor() as i64,
            energy: self.energy_at(seconds),
            ..TrackPosition::default()
        };
        let current = spans.iter().rposition(|span| seconds >= span.start).unwrap_or(0);
        if let Some(span) = spans.get(current) {
            position.section = span.index;
            position.kind = span.kind;
            position.progress = if span.end > span.start { ((seconds - span.start) / (span.end - span.start)).clamp(0.0, 1.0) as f32 } else { 0.0 };
            position.seconds_to_next = (span.end - seconds).max(0.0);
        }
        // The next drop: a later section, or this one again after a loop.
        position.seconds_to_drop = spans
            .iter()
            .filter(|span| span.kind == SectionKind::Drop && span.start > seconds)
            .map(|span| span.start - seconds)
            .next();
        position.beats_to_next = position.seconds_to_next / grid.seconds_per_beat();
        position.beats_to_drop = position.seconds_to_drop.map(|s| s / grid.seconds_per_beat());
        position
    }
}

/// Where the playback is in the structure of the track.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct TrackPosition {
    pub seconds: f64,
    /// Beats from the first downbeat (negative before it).
    pub beats: f64,
    /// Bar from the first downbeat (bar 0; -1 before it).
    pub bar: i64,
    /// Index of the current section.
    pub section: u32,
    pub kind: SectionKind,
    /// 0..1 inside the section.
    pub progress: f32,
    pub seconds_to_next: f64,
    pub beats_to_next: f64,
    /// `None` when no drop comes later in the track.
    pub seconds_to_drop: Option<f64>,
    pub beats_to_drop: Option<f64>,
    /// 0..1, from the energy curve.
    pub energy: f32,
}

/// `track.analysis` / `track.analyze` answer: the file, resolved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TrackAnalysisView {
    /// Content path of the track.
    pub path: String,
    /// Content path of the `.oxbeat` file.
    pub analysis_path: String,
    /// The grid in use (manual corrections included).
    pub grid: BeatGrid,
    /// Seconds of the first downbeat.
    pub first_downbeat: f64,
    pub duration: f64,
    pub bars: u32,
    pub sections: Vec<SectionSpan>,
    pub tempo_confidence: f32,
    pub downbeat_confidence: f32,
    /// The detected values, before the corrections.
    pub detected: Detected,
    pub manual: Manual,
}

impl TrackAnalysisView {
    pub fn new(path: &str, analysis: &TrackAnalysis) -> Self {
        let grid = analysis.grid();
        Self {
            path: path.to_owned(),
            analysis_path: analysis_path(path),
            grid,
            first_downbeat: grid.first_downbeat(),
            duration: analysis.duration,
            bars: grid.bar_count(analysis.duration),
            sections: analysis.spans(),
            tempo_confidence: analysis.detected.tempo_confidence,
            downbeat_confidence: analysis.detected.downbeat_confidence,
            detected: analysis.detected.clone(),
            manual: analysis.manual.clone(),
        }
    }
}

/// `track.edit` parameters: a correction by hand. Several fields may come
/// together; they apply in this order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TrackEdit {
    /// Content path of the track.
    pub path: String,
    #[serde(default)]
    pub bpm: Option<f64>,
    #[serde(default)]
    pub first_beat: Option<f64>,
    #[serde(default)]
    pub downbeat: Option<u32>,
    /// Moves the section that starts at bar `move_bar` to bar `to_bar`.
    #[serde(default)]
    pub move_bar: Option<u32>,
    #[serde(default)]
    pub to_bar: Option<u32>,
    /// Adds a section (or changes the kind of the one) at `bar` with `kind`.
    #[serde(default)]
    pub bar: Option<u32>,
    #[serde(default)]
    pub kind: Option<SectionKind>,
    /// Removes the section that starts at this bar.
    #[serde(default)]
    pub remove_bar: Option<u32>,
    /// Drops every correction (back to what was detected).
    #[serde(default)]
    pub reset: bool,
}

impl TrackAnalysis {
    /// Applies a correction to `manual`.
    pub fn apply_edit(&mut self, edit: &TrackEdit) -> Result<(), String> {
        if edit.reset {
            self.manual = Manual::default();
        }
        if let Some(bpm) = edit.bpm {
            if !(20.0..=400.0).contains(&bpm) {
                return Err(format!("tempo {bpm} out of 20..400 BPM"));
            }
            self.manual.bpm = Some(bpm);
        }
        if let Some(first) = edit.first_beat {
            if !first.is_finite() || first < 0.0 {
                return Err("first_beat must be a time in seconds ≥ 0".into());
            }
            self.manual.first_beat = Some(first);
        }
        if let Some(downbeat) = edit.downbeat {
            self.manual.downbeat = Some(downbeat % self.detected.grid.beats_per_bar.max(1));
        }
        let bars = self.grid().bar_count(self.duration).max(1);
        let mut sections = self.sections();
        let mut changed = false;
        match (edit.move_bar, edit.to_bar) {
            (Some(from), Some(to)) => {
                let i = sections.iter().position(|s| s.bar == from).ok_or_else(|| format!("no section starts at bar {from}"))?;
                if i == 0 {
                    return Err("the first section always starts at bar 0".into());
                }
                let low = sections[i - 1].bar + 1;
                let high = sections.get(i + 1).map_or(bars.saturating_sub(1), |next| next.bar.saturating_sub(1));
                if low > high {
                    return Err("no room to move this section".into());
                }
                sections[i].bar = to.clamp(low, high);
                changed = true;
            }
            (None, None) => {}
            _ => return Err("`move_bar` and `to_bar` go together".into()),
        }
        match (edit.bar, edit.kind) {
            (Some(bar), Some(kind)) => {
                if bar >= bars {
                    return Err(format!("bar {bar} is past the end of the track ({bars} bars)"));
                }
                match sections.iter_mut().find(|s| s.bar == bar) {
                    Some(section) => section.kind = kind,
                    None => sections.push(Section { bar, kind }),
                }
                changed = true;
            }
            (Some(bar), None) => match sections.iter().find(|s| s.bar == bar) {
                Some(_) => {}
                None => return Err(format!("no section starts at bar {bar}: give `kind` to add one")),
            },
            (None, Some(_)) => return Err("`kind` needs `bar`".into()),
            (None, None) => {}
        }
        if let Some(bar) = edit.remove_bar {
            let i = sections.iter().position(|s| s.bar == bar).ok_or_else(|| format!("no section starts at bar {bar}"))?;
            if sections.len() == 1 {
                return Err("a track keeps at least one section".into());
            }
            sections.remove(i);
            changed = true;
        }
        if changed {
            sections.sort_by_key(|s| s.bar);
            sections.dedup_by_key(|s| s.bar);
            if let Some(first) = sections.first_mut() {
                first.bar = 0;
            }
            self.manual.sections = Some(sections);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> TrackAnalysis {
        TrackAnalysis {
            version: ANALYSIS_VERSION,
            source_hash: "x".into(),
            duration: 60.0,
            detected: Detected {
                grid: BeatGrid { bpm: 120.0, first_beat: 0.25, downbeat: 1, beats_per_bar: 4 },
                energy: vec![0.5; 120],
                sections: vec![
                    Section { bar: 0, kind: SectionKind::Intro },
                    Section { bar: 8, kind: SectionKind::Build },
                    Section { bar: 12, kind: SectionKind::Drop },
                ],
                ..Default::default()
            },
            manual: Manual::default(),
        }
    }

    #[test]
    fn grid_and_positions() {
        let a = sample();
        let grid = a.grid();
        assert!((grid.first_downbeat() - 0.75).abs() < 1e-9);
        assert!((grid.bar_time(8.0) - 16.75).abs() < 1e-9);
        let p = a.position(17.75);
        assert_eq!(p.kind, SectionKind::Build);
        assert_eq!(p.bar, 8);
        assert!((p.progress - 0.125).abs() < 1e-6);
        assert!((p.seconds_to_drop.unwrap() - 7.0).abs() < 1e-9);
        assert!((p.beats_to_drop.unwrap() - 14.0).abs() < 1e-9);
        // Before the first downbeat: bar -1, first section.
        let p = a.position(0.1);
        assert_eq!(p.bar, -1);
        assert_eq!(p.section, 0);
        // In the drop: no later drop.
        assert!(a.position(40.0).seconds_to_drop.is_none());
    }

    #[test]
    fn a_trimmed_track_keeps_its_bars_where_they_sound() {
        let a = sample();
        // Two seconds in: beat 4 of the grid (2.25 s) is the first one left.
        let cut = a.trimmed(2.0, 50.0);
        let grid = cut.grid();
        assert!((grid.first_beat - 0.25).abs() < 1e-9 && grid.downbeat == 1, "{grid:?}");
        for seconds in [2.5, 17.75, 24.9, 40.0] {
            let (before, after) = (a.position(seconds), cut.position(seconds - 2.0));
            assert_eq!(before.kind, after.kind, "{seconds}");
            assert_eq!(before.beats.rem_euclid(4.0), after.beats.rem_euclid(4.0), "{seconds}");
        }
        // The cut is in the middle of the build: it is the first section now.
        let cut = a.trimmed(20.0, 40.0);
        assert_eq!(cut.sections().iter().map(|s| s.kind).collect::<Vec<_>>(), [SectionKind::Build, SectionKind::Drop]);
        assert_eq!(cut.duration, 20.0);
        // The drop is cut away.
        assert_eq!(a.trimmed(0.0, 20.0).sections().len(), 2);
        assert_eq!(a.trimmed(0.0, 60.0).grid(), a.grid());
    }

    #[test]
    fn edits_go_to_manual_and_survive() {
        let mut a = sample();
        a.apply_edit(&TrackEdit { path: String::new(), move_bar: Some(8), to_bar: Some(4), ..Default::default() }).unwrap();
        assert_eq!(a.sections()[1].bar, 4);
        assert_eq!(a.detected.sections[1].bar, 8);
        // A section cannot jump past its neighbours.
        a.apply_edit(&TrackEdit { move_bar: Some(4), to_bar: Some(40), ..Default::default() }).unwrap();
        assert_eq!(a.sections()[1].bar, 11);
        a.apply_edit(&TrackEdit { bar: Some(20), kind: Some(SectionKind::Break), ..Default::default() }).unwrap();
        assert_eq!(a.sections().len(), 4);
        a.apply_edit(&TrackEdit { remove_bar: Some(20), ..Default::default() }).unwrap();
        assert_eq!(a.sections().len(), 3);
        let text = a.to_ron();
        let back = TrackAnalysis::from_ron(&text).unwrap();
        assert_eq!(back, a);
        a.apply_edit(&TrackEdit { reset: true, ..Default::default() }).unwrap();
        assert!(!a.has_manual());
        assert!(a.apply_edit(&TrackEdit { move_bar: Some(0), to_bar: Some(2), ..Default::default() }).is_err());
    }

    #[test]
    fn kinds_parse() {
        for kind in SectionKind::ALL {
            assert_eq!(SectionKind::parse(kind.key()), Some(kind));
            assert_eq!(SectionKind::from_index(kind.index()), Some(kind));
        }
        assert_eq!(SectionKind::parse("Build-up"), Some(SectionKind::Build));
    }
}
