//! A clip being edited: its samples, the edits of its sidecar and the undo
//! history. The clip itself is only read.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result};
use oxide_protocol::wave::{self, Cues, LoopRegion, Marker, WaveEdit};
use oxide_wave::{Gain, Measures, Peaks, Sound};

const UNDO_STEPS: usize = 200;

/// The decoded clip and the summary of its waveform.
pub struct Clip {
    pub sound: Sound,
    pub peaks: Peaks,
    /// `blake3` of the file, to see when it changes on disk.
    pub hash: blake3::Hash,
    pub bytes: usize,
}

impl Clip {
    pub fn read(file: &Path) -> Result<Self> {
        let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
        let sound = Sound::decode(&bytes)?;
        let peaks = Peaks::new(&sound);
        Ok(Self { peaks, sound, hash: blake3::hash(&bytes), bytes: bytes.len() })
    }
}

/// The measures of the file and of what plays after the edits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Analysis {
    pub source: Measures,
    pub gain: Gain,
    pub result: Measures,
}

pub fn analyse(clip: &Clip, edit: &WaveEdit) -> Analysis {
    let (duration, range) = (clip.sound.duration(), edit.range(clip.sound.duration()));
    let source = oxide_wave::measure(&clip.sound, (0.0, duration));
    // The gain is for the part that is left.
    let left = if range == (0.0, duration) { source } else { oxide_wave::measure(&clip.sound, range) };
    let result = oxide_wave::render(&clip.sound, edit);
    Analysis { gain: oxide_wave::gain(edit, &left), result: oxide_wave::measure(&result, (0.0, result.duration())), source }
}

pub struct Document {
    /// Path in the Content.
    pub path: String,
    pub file: PathBuf,
    saved: WaveEdit,
    edit: WaveEdit,
    undo: Vec<WaveEdit>,
    redo: Vec<WaveEdit>,
    pub clip: Option<Arc<Clip>>,
}

impl Document {
    pub fn open(path: &str, content: &Path) -> Result<Self> {
        let file = content.join(path);
        let saved = oxide_wave::sidecar::read(&file)?.unwrap_or_default();
        Ok(Self { path: path.to_owned(), file, edit: saved.clone(), saved, undo: Vec::new(), redo: Vec::new(), clip: None })
    }

    pub fn edit(&self) -> &WaveEdit {
        &self.edit
    }

    pub fn duration(&self) -> f64 {
        self.clip.as_ref().map_or(0.0, |clip| clip.sound.duration())
    }

    /// The clip is read (or replaced): the edits stay inside it.
    pub fn set_clip(&mut self, clip: Arc<Clip>) {
        let clean = !self.is_dirty();
        self.clip = Some(clip);
        self.change_live(|_| {});
        // Numbers put in their range are not a change of the user.
        if clean {
            self.saved = self.edit.clone();
        }
    }

    pub fn cues(&self) -> Cues {
        self.edit.cues(self.duration())
    }

    pub fn is_dirty(&self) -> bool {
        self.edit != self.saved
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// The state before a change (or a drag) goes in the history.
    pub fn checkpoint(&mut self) {
        self.undo.push(self.edit.clone());
        if self.undo.len() > UNDO_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// A drag that ended where it started leaves no step.
    pub fn settle(&mut self) {
        if self.undo.last() == Some(&self.edit) {
            self.undo.pop();
        }
    }

    /// Changes the edits without a step of undo (during a drag).
    pub fn change_live(&mut self, change: impl FnOnce(&mut WaveEdit)) {
        change(&mut self.edit);
        if let Some(clip) = &self.clip {
            self.edit.tidy(clip.sound.duration());
        }
    }

    /// One change, one step of undo. `true` if something changed.
    pub fn change(&mut self, change: impl FnOnce(&mut WaveEdit)) -> bool {
        let before = self.edit.clone();
        self.change_live(change);
        if self.edit == before {
            return false;
        }
        let after = std::mem::replace(&mut self.edit, before);
        self.checkpoint();
        self.edit = after;
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.edit, previous));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.edit, next));
        true
    }

    pub fn revert(&mut self) {
        let saved = self.saved.clone();
        self.change(|edit| *edit = saved);
    }

    /// Writes the sidecar.
    pub fn save(&mut self) -> Result<()> {
        oxide_wave::sidecar::write(&self.file, &self.edit)?;
        self.saved = self.edit.clone();
        Ok(())
    }

    /// The sidecar changed on disk (a rename, another program): it is read
    /// again, unless there are unsaved edits. `true` if the edits changed.
    pub fn follow_file(&mut self) -> bool {
        if self.is_dirty() {
            return false;
        }
        let Ok(found) = oxide_wave::sidecar::read(&self.file) else { return false };
        let found = found.unwrap_or_default();
        if found == self.saved {
            return false;
        }
        self.saved = found.clone();
        self.edit = found;
        self.undo.clear();
        self.redo.clear();
        true
    }

    // ----- markers and loops

    /// Adds a marker and answers with its name: `name` if it is free.
    pub fn add_marker(&mut self, at: f64, name: Option<&str>) -> String {
        let name = unique(name, "Marker", self.edit.markers.iter().map(|marker| marker.name.as_str()));
        let marker = Marker { name: name.clone(), at };
        self.change(|edit| edit.markers.push(marker));
        name
    }

    /// Adds a loop region; the first one is the one that plays.
    pub fn add_loop(&mut self, start: f64, end: f64, name: Option<&str>) -> Option<String> {
        if (end - start).abs() < wave::SHORTEST {
            return None;
        }
        let name = unique(name, "Loop", self.edit.loops.iter().map(|region| region.name.as_str()));
        let region = LoopRegion { name: name.clone(), start, end };
        self.change(|edit| {
            edit.loops.push(region);
            edit.play_loop.get_or_insert_with(|| name.clone());
        });
        Some(name)
    }
}

/// `wanted` if nobody has it, else a numbered name.
pub fn unique<'a>(wanted: Option<&str>, stem: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    match wanted.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) if !taken.clone().any(|other| other == name) => name.to_owned(),
        Some(name) => WaveEdit::free_name(taken, name),
        None => WaveEdit::free_name(taken, stem),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document() -> Document {
        let frames = (0..48_000).map(|i| [(i as f32 * 0.05).sin() * 0.25; 2]).collect();
        let sound = Sound::new(frames, 48_000);
        let peaks = Peaks::new(&sound);
        Document {
            path: "a.wav".into(),
            file: PathBuf::from("a.wav"),
            saved: WaveEdit::default(),
            edit: WaveEdit::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            clip: Some(Arc::new(Clip { sound, peaks, hash: blake3::hash(b""), bytes: 0 })),
        }
    }

    #[test]
    fn changes_undo_one_by_one_and_nothing_is_not_a_change() {
        let mut doc = document();
        assert!(!doc.change(|edit| edit.trim_end = Some(5.0)), "the end of the clip is no trim");
        assert!(doc.change(|edit| edit.trim_start = 0.25));
        assert_eq!(doc.add_marker(0.5, None), "Marker 1");
        assert_eq!(doc.add_marker(0.6, Some("Marker 1")), "Marker 1 1");
        assert!(doc.is_dirty());
        assert!(doc.undo() && doc.undo());
        assert!(doc.edit().markers.is_empty() && doc.edit().trim_start == 0.25);
        assert!(doc.redo());
        assert_eq!(doc.edit().markers.len(), 1);
        doc.revert();
        assert!(!doc.is_dirty() && doc.can_undo());
    }

    #[test]
    fn a_drag_is_one_step() {
        let mut doc = document();
        doc.checkpoint();
        for step in 1..10 {
            doc.change_live(|edit| edit.trim_start = f64::from(step) * 0.01);
        }
        doc.settle();
        assert!(doc.undo() && !doc.can_undo());
        assert_eq!(doc.edit().trim_start, 0.0);
    }

    #[test]
    fn the_first_loop_plays_and_the_measures_see_the_gain() {
        let mut doc = document();
        assert_eq!(doc.add_loop(0.2, 0.2, None), None);
        assert_eq!(doc.add_loop(0.2, 0.4, None).as_deref(), Some("Loop 1"));
        assert_eq!(doc.add_loop(0.5, 0.7, None).as_deref(), Some("Loop 2"));
        assert_eq!(doc.cues().play_loop, Some((0.2, 0.4)));
        doc.change(|edit| edit.normalize = Some(Default::default()));
        let analysis = analyse(doc.clip.as_ref().unwrap(), doc.edit());
        assert!((analysis.gain.db - 11.04).abs() < 0.05, "{:?}", analysis.gain);
        assert!((analysis.result.peak_db + 1.0).abs() < 0.01);
    }
}
