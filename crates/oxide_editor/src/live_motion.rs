//! Smooth motion for the Live readouts (clock, beat meter, music position,
//! playhead) between two readings from the game.
//!
//! The panels read the game's state back to back, as fast as the game
//! answers (one reading per game frame at best), and draw at the refresh
//! rate of the screen: in between, the clock and the music move on by the
//! time passed since the reading. A reading is never pushed further than
//! [`MAX_AHEAD`], so a game that stops answering freezes the readouts
//! instead of letting them run away.

use oxide_protocol::live::{ClockState, MusicTrackState};
use std::time::Instant;

/// The longest a reading is moved forward (seconds).
pub const MAX_AHEAD: f64 = 0.25;

/// Seconds since a reading taken at `at`, capped at [`MAX_AHEAD`].
pub fn ahead(at: Option<Instant>) -> f64 {
    at.map_or(0.0, |at| at.elapsed().as_secs_f64().min(MAX_AHEAD))
}

/// The clock `seconds` after the reading, at its tempo.
pub fn advance_clock(clock: &ClockState, seconds: f64) -> ClockState {
    if !clock.playing || clock.bpm <= 0.0 || seconds <= 0.0 {
        return clock.clone();
    }
    // The same derivation as the game's clock (`oxide_audio::clock`).
    let beats = clock.beats + seconds * clock.bpm / 60.0;
    let per_bar = i64::from(clock.beats_per_bar.max(1));
    let beat = beats.floor() as i64;
    ClockState { beats, bar: beat.div_euclid(per_bar), beat_in_bar: beat.rem_euclid(per_bar) as u32, phase: beats - beats.floor(), ..clock.clone() }
}

/// The position (seconds) of a playing track `seconds` after the reading.
pub fn advance_track(track: &MusicTrackState, seconds: f64) -> f64 {
    if track.pending || seconds <= 0.0 || track.duration <= 0.0 {
        return track.position;
    }
    let position = track.position + seconds;
    if track.looping { position.rem_euclid(track.duration) } else { position.min(track.duration) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(beats: f64) -> ClockState {
        let beat = beats.floor() as i64;
        ClockState { bpm: 120.0, beats_per_bar: 4, playing: true, beats, bar: beat.div_euclid(4), beat_in_bar: beat.rem_euclid(4) as u32, phase: beats.fract(), ..Default::default() }
    }

    #[test]
    fn the_clock_moves_on_by_the_tempo() {
        // 120 BPM: half a second is one beat.
        let moved = advance_clock(&clock(3.75), 0.5);
        assert!((moved.beats - 4.75).abs() < 1e-9);
        assert_eq!((moved.bar, moved.beat_in_bar), (1, 0));
        assert!((moved.phase - 0.75).abs() < 1e-9);
    }

    #[test]
    fn a_stopped_clock_stays() {
        let stopped = ClockState { playing: false, ..clock(2.5) };
        assert_eq!(advance_clock(&stopped, 0.2), stopped);
    }

    #[test]
    fn a_track_moves_on_and_loops_or_stops_at_the_end() {
        let track = MusicTrackState { position: 9.9, duration: 10.0, ..Default::default() };
        assert!((advance_track(&track, 0.05) - 9.95).abs() < 1e-9);
        assert_eq!(advance_track(&track, 0.2), 10.0);
        let looping = MusicTrackState { looping: true, ..track.clone() };
        assert!((advance_track(&looping, 0.2) - 0.1).abs() < 1e-9);
        let waiting = MusicTrackState { pending: true, ..track };
        assert_eq!(advance_track(&waiting, 0.2), 9.9);
    }
}
