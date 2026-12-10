//! Where the music is in the structure of its track (`docs/live.md`,
//! "Track analysis").
//!
//! The import analyses every track offline (crate `oxide_beat`) into
//! `<track>.oxbeat`: tempo, beat grid, downbeats, energy curve and sections.
//! The clip loader reads it with the track ([`AudioClip::analysis`]); the
//! file is also an asset of its own ([`TrackAnalysisAsset`]) so a correction
//! made in the editor reaches the running game.
//!
//! [`MusicStructure`] is updated once a frame, after the clock: the current
//! section of the music player's track, how far into it, how long until the
//! next section and the next drop, the energy, and two edges for this frame
//! (a section starts, a drop starts). Tarsia reads it as `track.*`.

use std::sync::Arc;

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::prelude::*;
pub use oxide_protocol::track::{SectionKind, TrackAnalysis, TrackPosition};

use crate::music::MusicPlayer;

/// A `.oxbeat` file as an asset.
#[derive(Asset, TypePath, Clone, Debug)]
pub struct TrackAnalysisAsset(pub Arc<TrackAnalysis>);

#[derive(Default, TypePath)]
pub struct TrackAnalysisLoader;

impl AssetLoader for TrackAnalysisLoader {
    type Asset = TrackAnalysisAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = String::from_utf8(bytes).map_err(std::io::Error::other)?;
        TrackAnalysis::from_ron(&text).map(|analysis| TrackAnalysisAsset(Arc::new(analysis))).map_err(std::io::Error::other)
    }

    fn extensions(&self) -> &[&str] {
        &[oxide_protocol::track::EXTENSION]
    }
}

/// Returned by the `*_to_drop` readings when no drop comes later.
pub const NO_DROP: f32 = 9999.0;

/// The structure of the music this frame.
#[derive(Resource, Default, Debug, Clone)]
pub struct MusicStructure {
    /// The analysed track playing, if any.
    pub path: Option<String>,
    pub position: Option<TrackPosition>,
    /// A section started this frame (the start of the track included).
    pub section_started: bool,
    /// A drop started this frame.
    pub drop_started: bool,
    last: Option<(String, u32, i64)>,
}

impl MusicStructure {
    /// Kind of the current section (Intro 0, Build 1, Drop 2, Break 3,
    /// Outro 4), -1 without an analysed track.
    pub fn section_kind(&self) -> f32 {
        self.position.map_or(-1.0, |p| p.kind.index() as f32)
    }

    pub fn section_index(&self) -> f32 {
        self.position.map_or(-1.0, |p| p.section as f32)
    }

    /// 1 while the current section is of this kind.
    pub fn is(&self, kind: SectionKind) -> f32 {
        f32::from(u8::from(self.position.is_some_and(|p| p.kind == kind)))
    }

    pub fn progress(&self) -> f32 {
        self.position.map_or(0.0, |p| p.progress)
    }

    pub fn beats_to_next(&self) -> f32 {
        self.position.map_or(0.0, |p| p.beats_to_next as f32)
    }

    pub fn seconds_to_next(&self) -> f32 {
        self.position.map_or(0.0, |p| p.seconds_to_next as f32)
    }

    pub fn beats_to_drop(&self) -> f32 {
        self.position.and_then(|p| p.beats_to_drop).map_or(NO_DROP, |b| b as f32)
    }

    pub fn seconds_to_drop(&self) -> f32 {
        self.position.and_then(|p| p.seconds_to_drop).map_or(NO_DROP, |s| s as f32)
    }

    /// 0 → 1 over the last `beats` before the next drop (0 otherwise): the
    /// tension of a build-up.
    pub fn drop_ramp(&self, beats: f32) -> f32 {
        let left = self.beats_to_drop();
        if left >= NO_DROP || beats <= 0.0 { 0.0 } else { (1.0 - left / beats).clamp(0.0, 1.0) }
    }

    pub fn energy(&self) -> f32 {
        self.position.map_or(0.0, |p| p.energy)
    }

    /// Beats from the first downbeat of the track.
    pub fn beats(&self) -> f32 {
        self.position.map_or(0.0, |p| p.beats as f32)
    }

    pub fn bar(&self) -> f32 {
        self.position.map_or(0.0, |p| p.bar as f32)
    }

    /// Follows a new position (or none) and computes this frame's edges.
    pub fn follow(&mut self, path: Option<&str>, position: Option<TrackPosition>) {
        self.path = path.map(str::to_owned);
        self.position = position;
        let now = path.zip(position).map(|(path, p)| (path.to_owned(), p.section, (p.seconds * 1000.0) as i64));
        self.section_started = false;
        self.drop_started = false;
        if let Some((path, section, millis)) = &now {
            let changed = match &self.last {
                None => true,
                // Another track, another section, or a jump back (a loop). The
                // position between two audio updates is extrapolated and can step
                // back by a few milliseconds: that is not a jump.
                Some((last_path, last_section, last_millis)) => {
                    last_path != path || last_section != section || *millis + JUMP_BACK_MILLIS < *last_millis
                }
            };
            if changed {
                self.section_started = true;
                self.drop_started = position.is_some_and(|p| p.kind == SectionKind::Drop);
            }
        }
        self.last = now;
    }
}

/// How far back the position must go to count as a jump (a loop, a seek).
const JUMP_BACK_MILLIS: i64 = 1000;

/// `PreUpdate`, after the clock.
pub(crate) fn update_structure(player: Res<MusicPlayer>, time: Res<Time<Real>>, mut structure: ResMut<MusicStructure>) {
    let now = time.elapsed_secs_f64();
    let position = player.structure(now);
    structure.follow(position.as_ref().map(|_| player.current_path().unwrap_or_default()), position);
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::track::{BeatGrid, Detected, Section};

    fn analysis() -> TrackAnalysis {
        TrackAnalysis {
            duration: 60.0,
            detected: Detected {
                grid: BeatGrid { bpm: 120.0, first_beat: 0.0, downbeat: 0, beats_per_bar: 4 },
                sections: vec![
                    Section { bar: 0, kind: SectionKind::Intro },
                    Section { bar: 4, kind: SectionKind::Build },
                    Section { bar: 8, kind: SectionKind::Drop },
                ],
                ..default()
            },
            ..default()
        }
    }

    #[test]
    fn edges_fire_once() {
        let a = analysis();
        let mut s = MusicStructure::default();
        s.follow(Some("t.ogg"), Some(a.position(0.1)));
        assert!(s.section_started && !s.drop_started);
        s.follow(Some("t.ogg"), Some(a.position(0.2)));
        assert!(!s.section_started);
        // Build-up: 8 s (4 bars) from 8 s; the drop at 16 s.
        s.follow(Some("t.ogg"), Some(a.position(12.0)));
        assert!(s.section_started);
        assert_eq!(s.section_kind(), 1.0);
        assert!((s.beats_to_drop() - 8.0).abs() < 1e-4);
        assert!((s.drop_ramp(16.0) - 0.5).abs() < 1e-4);
        s.follow(Some("t.ogg"), Some(a.position(16.01)));
        assert!(s.section_started && s.drop_started);
        // The extrapolated position steps back a little: no new edge.
        s.follow(Some("t.ogg"), Some(a.position(16.2)));
        s.follow(Some("t.ogg"), Some(a.position(16.19)));
        assert!(!s.section_started && !s.drop_started);
        assert_eq!(s.is(SectionKind::Drop), 1.0);
        assert_eq!(s.beats_to_drop(), NO_DROP);
        s.follow(None, None);
        assert_eq!(s.section_kind(), -1.0);
    }

    #[test]
    fn update_structure_has_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(update_structure).initialize(&mut world);
    }
}
