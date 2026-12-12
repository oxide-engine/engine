//! The `<clip>.oxwave` file next to a clip.

use std::path::{Path, PathBuf};

use anyhow::Context;

use oxide_protocol::wave::{WaveEdit, edit_path};
use crate::wav;

/// The sidecar of a clip file.
pub fn of(clip: &Path) -> PathBuf {
    PathBuf::from(edit_path(&clip.to_string_lossy()))
}

/// The edits of a clip: its sidecar, else the markers and loops written in
/// the file (a WAV), else none.
pub fn read(clip: &Path) -> anyhow::Result<Option<WaveEdit>> {
    let path = of(clip);
    match std::fs::read_to_string(&path) {
        Ok(text) => WaveEdit::from_ron(&text).map(Some).map_err(|error| anyhow::anyhow!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(embedded(clip)),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// The markers and loops that the clip itself carries.
pub fn embedded(clip: &Path) -> Option<WaveEdit> {
    let is_wav = clip.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("wav"));
    is_wav.then(|| std::fs::read(clip).ok()).flatten().and_then(|bytes| wav::read_cues(&bytes))
}

/// Writes the sidecar (through a temporary file, so a reader never sees half
/// of it). Edits that say what the clip already says need no file.
pub fn write(clip: &Path, edit: &WaveEdit) -> anyhow::Result<()> {
    let path = of(clip);
    if *edit == embedded(clip).unwrap_or_default() {
        return match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error).with_context(|| format!("cannot delete {}", path.display())),
            _ => Ok(()),
        };
    }
    let text = edit.to_ron() + "\n";
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    let temporary = path.with_extension("oxwave.tmp");
    std::fs::write(&temporary, text).with_context(|| format!("cannot write {}", temporary.display()))?;
    std::fs::rename(&temporary, &path).with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::wave::Marker;
    use crate::wav::{Metadata, SampleFormat};

    #[test]
    fn the_sidecar_wins_over_the_file_and_goes_away_when_it_says_nothing_new() {
        let dir = std::env::temp_dir().join(format!("oxide-wave-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("hit.wav");
        let markers = vec![Marker { name: "Impact".into(), at: 0.01 }];
        let metadata = Metadata { markers: markers.clone(), ..Default::default() };
        std::fs::write(&clip, wav::write(&crate::sound::sine(440.0, 0.5, 0.1, 48_000), 1, SampleFormat::Pcm16, &metadata).unwrap()).unwrap();
        let mut edit = read(&clip).unwrap().unwrap();
        assert_eq!(edit.markers, markers);
        write(&clip, &edit).unwrap();
        assert!(!of(&clip).exists());
        // No markers is an edit of a file that has some.
        edit.markers.clear();
        write(&clip, &edit).unwrap();
        assert_eq!(read(&clip).unwrap(), Some(WaveEdit::default()));
        std::fs::write(of(&clip), "(trim_start: oops)").unwrap();
        assert!(read(&clip).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
