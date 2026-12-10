//! The `<track>.oxbeat` file next to a track.

use std::path::{Path, PathBuf};

use anyhow::Context;
use oxide_protocol::track::{ANALYSIS_VERSION, TrackAnalysis, TrackEdit, analysis_path};

use crate::decode::{Audio, decode};

/// Hash of the bytes of a track (blake3, 32 hex digits).
pub fn source_hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex()[..32].to_owned()
}

/// The sidecar of a track file.
pub fn sidecar_of(track: &Path) -> PathBuf {
    PathBuf::from(analysis_path(&track.to_string_lossy()))
}

/// Reads a sidecar, if it is there and readable.
pub fn read(path: &Path) -> anyhow::Result<TrackAnalysis> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    TrackAnalysis::from_ron(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))
}

/// Writes a sidecar (through a temporary file, so a reader never sees half of it).
pub fn write(path: &Path, analysis: &TrackAnalysis) -> anyhow::Result<()> {
    let text = analysis.to_ron() + "\n";
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    let temporary = path.with_extension("oxbeat.tmp");
    std::fs::write(&temporary, text).with_context(|| format!("cannot write {}", temporary.display()))?;
    std::fs::rename(&temporary, path).with_context(|| format!("cannot write {}", path.display()))
}

/// Analyses the bytes of a track (no manual corrections).
pub fn analyze_bytes(bytes: &[u8]) -> anyhow::Result<(TrackAnalysis, Audio)> {
    let audio = decode(bytes)?;
    let detected = crate::analyze(&audio);
    Ok((TrackAnalysis { version: ANALYSIS_VERSION, source_hash: source_hash(bytes), duration: audio.duration(), detected, manual: Default::default() }, audio))
}

/// What [`refresh`] did.
pub struct Refresh {
    pub analysis: TrackAnalysis,
    /// The track was analysed now (it is new, changed, or `force`).
    pub analysed: bool,
    pub sidecar: PathBuf,
}

/// Brings the sidecar of `track` up to date: analyses the track when the
/// sidecar is missing, was made from other bytes or by another version of
/// the analysis, or when `force`; keeps the manual corrections of the old
/// sidecar.
pub fn refresh(track: &Path, force: bool) -> anyhow::Result<Refresh> {
    let bytes = std::fs::read(track).with_context(|| format!("cannot read {}", track.display()))?;
    let sidecar = sidecar_of(track);
    let old = read(&sidecar).ok();
    let hash = source_hash(&bytes);
    if !force
        && let Some(old) = &old
        && old.version == ANALYSIS_VERSION
        && old.source_hash == hash
    {
        return Ok(Refresh { analysis: old.clone(), analysed: false, sidecar });
    }
    let (mut analysis, _) = analyze_bytes(&bytes).with_context(|| track.display().to_string())?;
    if let Some(old) = old {
        analysis.manual = old.manual;
    }
    write(&sidecar, &analysis)?;
    Ok(Refresh { analysis, analysed: true, sidecar })
}

/// Applies a correction by hand to the sidecar of `track` (analysing the
/// track first if it has none) and writes it.
pub fn edit(track: &Path, edit: &TrackEdit) -> anyhow::Result<TrackAnalysis> {
    let mut analysis = refresh(track, false)?.analysis;
    analysis.apply_edit(edit).map_err(|e| anyhow::anyhow!(e))?;
    write(&sidecar_of(track), &analysis)?;
    Ok(analysis)
}

/// A waveform for a timeline: per column the peak and the share of the low
/// band (0 = only highs, 1 = only bass), as DJ software colours it.
pub fn waveform(audio: &Audio, columns: usize) -> Vec<(f32, f32)> {
    let n = audio.samples.len();
    if n == 0 || columns == 0 {
        return Vec::new();
    }
    // A one-pole low-pass at ~150 Hz splits bass from the rest.
    let alpha = 1.0 - (-2.0 * std::f32::consts::PI * 150.0 / audio.sample_rate.max(1) as f32).exp();
    let mut low = 0.0f32;
    let mut out = Vec::with_capacity(columns);
    let mut index = 0usize;
    for column in 0..columns {
        let end = ((column + 1) * n / columns).min(n);
        let (mut peak, mut low_power, mut power) = (0.0f32, 0.0f32, 0.0f32);
        while index < end {
            let s = audio.samples[index];
            low += alpha * (s - low);
            peak = peak.max(s.abs());
            low_power += low * low;
            power += s * s;
            index += 1;
        }
        out.push((peak.min(1.0), if power > 1e-12 { (low_power / power).clamp(0.0, 1.0) } else { 0.0 }));
    }
    out
}
