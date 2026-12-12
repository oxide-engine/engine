//! Audio clips: the analysis of the music tracks (`.oxbeat`) and the edits of
//! the waveform editor (`.oxwave`, `docs/audio.md`).
//!
//! The clip in the Content is never touched. When its edits change the sound
//! the game gets a WAV made from it, under the same logical path; markers and
//! loop regions, and the analysis of a trimmed track, go along with their
//! times counted from the cut.

use std::path::Path;
use std::time::Instant;

use anyhow::{Context as _, Result};
use oxide_project::{AssetRecord, Manifest, ManifestEntry};
use oxide_protocol::track::{TrackAnalysis, analysis_path};
use oxide_protocol::wave::{WaveEdit, edit_path};
use oxide_wave::Sound;
use oxide_wave::wav::{self, Metadata, SampleFormat};

use crate::import::{ImportReport, copy_blob, write_blob};

/// Changes when the same edits must give another sound.
const RENDER_VERSION: u32 = 1;

pub(crate) fn import_clip(content: &Path, imported: &Path, record: &AssetRecord, force: bool, manifest: &mut Manifest, report: &mut ImportReport) -> Result<()> {
    let file = content.join(&record.path);
    // New, changed or forced tracks are analysed again, the corrections by
    // hand stay.
    let started = Instant::now();
    let mut analysis = match oxide_beat::refresh(&file, force) {
        Ok(refresh) => {
            if refresh.analysed {
                report.tracks_analysed += 1;
                report.track_time += started.elapsed();
            }
            Some(refresh.analysis)
        }
        Err(error) => {
            report.warnings.push(format!("{}: track analysis: {error:#}", record.path));
            None
        }
    };
    let edit = oxide_wave::sidecar::read(&file).unwrap_or_else(|error| {
        report.warnings.push(format!("{error:#}"));
        None
    });
    let mut edited = None;
    if let Some(edit) = edit.filter(|edit| !edit.is_empty()) {
        match edited_clip(&file, imported, record, &edit, force) {
            Ok(clip) => {
                if edit.changes_sound() {
                    analysis = analysis.map(|analysis| analysis.trimmed(clip.range.0, clip.range.1));
                }
                if let Some(cues) = clip.cues {
                    let path = edit_path(&record.path);
                    let entry = write_blob(imported, record.guid, &path, cues.to_ron().as_bytes(), force)?;
                    manifest.entries.insert(path, entry);
                }
                edited = clip.sound;
            }
            // The clip as it is beats no clip.
            Err(error) => report.warnings.push(format!("{}: waveform edits: {error:#}", record.path)),
        }
    }
    if let Some(analysis) = &analysis {
        let path = analysis_path(&record.path);
        let entry = write_blob(imported, record.guid, &path, TrackAnalysis::to_ron(analysis).as_bytes(), force)?;
        manifest.entries.insert(path, entry);
    }
    let entry = match edited {
        Some(entry) => entry,
        None => copy_blob(content, imported, record, force, report)?,
    };
    manifest.entries.insert(record.path.clone(), entry);
    Ok(())
}

struct EditedClip {
    /// The part of the source that is left, in seconds.
    range: (f64, f64),
    /// The new sound, if the edits change it.
    sound: Option<ManifestEntry>,
    /// Markers and loop regions from the start of the new sound.
    cues: Option<WaveEdit>,
}

fn edited_clip(file: &Path, imported: &Path, record: &AssetRecord, edit: &WaveEdit, force: bool) -> Result<EditedClip> {
    let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
    let source = Sound::decode(&bytes)?;
    let mut edit = edit.clone();
    edit.tidy(source.duration());
    let range = edit.range(source.duration());

    let mut sound = None;
    if edit.changes_sound() {
        // Markers and loops do not make another sound.
        let audible = WaveEdit { markers: Vec::new(), loops: Vec::new(), play_loop: None, ..edit.clone() };
        let mut key = blake3::Hasher::new();
        key.update(&RENDER_VERSION.to_le_bytes()).update(&bytes).update(audible.to_ron().as_bytes());
        let blob = format!("{}.wav", &key.finalize().to_hex()[..32]);
        let out = imported.join(&blob);
        if force || !out.is_file() {
            let rendered = oxide_wave::render(&source, &edit);
            let channels = if rendered.mono { 1 } else { 2 };
            crate::import::write_atomic(&out, &wav::write(&rendered, channels, SampleFormat::Pcm16, &Metadata::default())?)?;
        }
        sound = Some(ManifestEntry { source: record.guid, blob, size: std::fs::metadata(&out)?.len() });
    }
    let cues = edit.cues(source.duration());
    let cues = (!cues.markers.is_empty() || !cues.loops.is_empty()).then(|| {
        let play_loop = edit.play_loop.filter(|name| cues.loops.iter().any(|region| region.name == *name));
        WaveEdit { markers: cues.markers, loops: cues.loops, play_loop, ..Default::default() }
    });
    Ok(EditedClip { range, sound, cues })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::wave::{Fade, LoopRegion, Marker, Normalize};

    #[test]
    fn the_game_gets_the_edited_clip_and_the_source_stays() {
        let dir = std::env::temp_dir().join(format!("oxide-import-wave-{}", std::process::id()));
        let (content, imported) = (dir.join("Content"), dir.join("imported"));
        std::fs::create_dir_all(&content).unwrap();
        std::fs::create_dir_all(&imported).unwrap();
        let frames = (0..48_000).map(|i| [(i as f32 * 0.05).sin() * 0.25; 2]).collect();
        let source = wav::write(&Sound::new(frames, 48_000), 1, SampleFormat::Pcm16, &Metadata::default()).unwrap();
        std::fs::write(content.join("hit.wav"), &source).unwrap();
        let record = AssetRecord {
            guid: oxide_project::AssetGuid::new(),
            path: "hit.wav".into(),
            kind: oxide_project::AssetKind::Audio,
            size: source.len() as u64,
            modified: 0,
            hash: blake3::hash(&source).to_hex().to_string(),
            dependencies: Vec::new(),
            missing: Vec::new(),
            texture: None,
            gltf: None,
            splat: None,
            animations: Vec::new(),
            joints: 0,
        };
        let import = |edit: WaveEdit| {
            oxide_wave::sidecar::write(&content.join("hit.wav"), &edit).unwrap();
            let (mut manifest, mut report) = (Manifest::default(), ImportReport::default());
            import_clip(&content, &imported, &record, false, &mut manifest, &mut report).unwrap();
            assert!(!report.warnings.iter().any(|warning| warning.contains("waveform")), "{:?}", report.warnings);
            manifest
        };

        let plain = import(WaveEdit::default());
        assert_eq!(std::fs::read(imported.join(&plain.entries["hit.wav"].blob)).unwrap(), source);
        assert!(!plain.entries.contains_key("hit.wav.oxwave"));

        let edit = WaveEdit {
            trim_start: 0.25,
            trim_end: Some(0.75),
            fade_in: Fade { seconds: 0.1, ..Default::default() },
            normalize: Some(Normalize::default()),
            markers: vec![Marker { name: "cut away".into(), at: 0.1 }, Marker { name: "hit".into(), at: 0.5 }],
            loops: vec![LoopRegion { name: "body".into(), start: 0.3, end: 0.9 }],
            play_loop: Some("body".into()),
            ..Default::default()
        };
        let edited = import(edit.clone());
        let sound = Sound::decode(&std::fs::read(imported.join(&edited.entries["hit.wav"].blob)).unwrap()).unwrap();
        assert!((sound.duration() - 0.5).abs() < 1e-3 && sound.mono);
        let peak = oxide_wave::measure(&sound, (0.0, 1.0)).peak_db;
        assert!((peak + 1.0).abs() < 0.05, "{peak}");
        let cues = std::fs::read_to_string(imported.join(&edited.entries["hit.wav.oxwave"].blob)).unwrap();
        let cues = WaveEdit::from_ron(&cues).unwrap().cues(sound.duration());
        assert_eq!(cues.markers, [Marker { name: "hit".into(), at: 0.25 }]);
        let (from, to) = cues.play_loop.unwrap();
        assert!((from - 0.05).abs() < 1e-9 && (to - 0.5).abs() < 1e-9);

        // Another marker, the same sound.
        let moved = import(WaveEdit { markers: vec![Marker { name: "hit".into(), at: 0.6 }], ..edit });
        assert_eq!(moved.entries["hit.wav"].blob, edited.entries["hit.wav"].blob);
        assert_ne!(moved.entries["hit.wav.oxwave"].blob, edited.entries["hit.wav.oxwave"].blob);
        assert_eq!(std::fs::read(content.join("hit.wav")).unwrap(), source);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
