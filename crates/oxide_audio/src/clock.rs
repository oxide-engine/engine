//! The musical clock of the game: tempo, position in beats and bars, phase,
//! transport (`docs/live.md`, "Clock e transport").
//!
//! It is one resource for the whole game, not per level: changing level does
//! not restart time, so visuals stay on the beat. Sources:
//!
//! - internal: tempo set by hand, by code or by tap tempo;
//! - the music player: while a track with an analysis or a known tempo
//!   plays, the position comes from the playback position of the track
//!   (sample accurate, read from kira) and the clock follows it through
//!   loops and crossfades. With an analysis, bar 0 is the first downbeat of
//!   the track, so the position is negative during its lead-in;
//! - the audio analysis: with `follow_analysis`, the tempo slides towards
//!   the estimate and the phase locks onto the kicks;
//! - MIDI clock (24 pulses per quarter note), fed by `oxide_live`.
//!
//! Signals read it once a frame; quantised starts ("next bar") compute the
//! remaining time from it and schedule the audio with a sub-frame delay.

use std::collections::VecDeque;

use bevy::prelude::*;
pub use oxide_protocol::live::{ClockSource, ClockState};

use crate::analysis::AudioAnalysis;
use crate::music::MusicPlayer;

/// Tempo limits.
pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 400.0;
/// Pulses per quarter note of MIDI clock.
pub const MIDI_PPQN: f64 = 24.0;

#[derive(Resource, Debug, Clone)]
pub struct MusicClock {
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub playing: bool,
    /// Chosen source; the music player takes over while it plays a track
    /// with a tempo.
    pub source: ClockSource,
    /// With the internal source, follow the tempo estimated by the analysis.
    pub follow_analysis: bool,
    beats: f64,
    previous: f64,
    /// The source used in the last frame.
    effective: ClockSource,
    taps: VecDeque<f64>,
    midi: MidiSync,
    last_kick: Option<f64>,
    /// Grows at every jump of the position (stop, a new position, MIDI
    /// Start or Song Position): who follows the clock (MIDI clock out) knows
    /// the position did not move by itself.
    pub jumps: u64,
}

/// MIDI clock as a receiver follows it (MIDI 1.0: Start, Continue and Stop,
/// Song Position Pointer, 24 pulses per quarter note).
#[derive(Debug, Clone, Default)]
struct MidiSync {
    /// Song position in pulses.
    position: u64,
    /// After Start or Continue, until Stop.
    running: bool,
    /// Start or Continue arrived: playback begins at the next pulse, which
    /// is the current position (it does not advance it).
    armed: bool,
    last_pulse: Option<f64>,
    intervals: VecDeque<f64>,
    /// Pulse times of the last second.
    recent: VecDeque<f64>,
}

impl Default for MusicClock {
    fn default() -> Self {
        Self {
            bpm: 120.0,
            beats_per_bar: 4,
            playing: true,
            source: ClockSource::Internal,
            follow_analysis: false,
            beats: 0.0,
            previous: 0.0,
            effective: ClockSource::Internal,
            taps: VecDeque::new(),
            midi: MidiSync::default(),
            last_kick: None,
            jumps: 0,
        }
    }
}

fn fract(x: f64) -> f64 {
    x - x.floor()
}

impl MusicClock {
    /// Position in beats.
    pub fn beats(&self) -> f64 {
        self.beats
    }

    /// Position in beats at the end of the previous frame.
    pub fn previous_beats(&self) -> f64 {
        self.previous
    }

    pub fn beat(&self) -> i64 {
        self.beats.floor() as i64
    }

    pub fn bar(&self) -> i64 {
        (self.beats / f64::from(self.beats_per_bar.max(1))).floor() as i64
    }

    pub fn beat_in_bar(&self) -> u32 {
        self.beat().rem_euclid(i64::from(self.beats_per_bar.max(1))) as u32
    }

    /// 0..1 inside the beat.
    pub fn phase(&self) -> f64 {
        fract(self.beats)
    }

    /// 0..1 inside a span of `division` beats (4 = a bar in 4/4, 0.5 = an eighth).
    pub fn phase_of(&self, division: f64) -> f64 {
        if division <= 0.0 { 0.0 } else { fract(self.beats / division) }
    }

    /// Whether a multiple of `division` beats was crossed this frame.
    pub fn crossed(&self, division: f64) -> bool {
        division > 0.0 && self.beats > self.previous && (self.beats / division).floor() != (self.previous / division).floor()
    }

    pub fn seconds_per_beat(&self) -> f64 {
        60.0 / self.bpm.clamp(MIN_BPM, MAX_BPM)
    }

    pub fn next_beat(&self) -> f64 {
        self.beats.floor() + 1.0
    }

    pub fn next_bar(&self) -> f64 {
        let bar = f64::from(self.beats_per_bar.max(1));
        ((self.beats / bar).floor() + 1.0) * bar
    }

    /// Seconds from now to the position `beats`, at the current tempo.
    pub fn seconds_until(&self, beats: f64) -> f64 {
        ((beats - self.beats) * self.seconds_per_beat()).max(0.0)
    }

    pub fn set_bpm(&mut self, bpm: f64) {
        if bpm.is_finite() {
            self.bpm = bpm.clamp(MIN_BPM, MAX_BPM);
        }
    }

    /// Jumps to a position.
    pub fn set_beats(&mut self, beats: f64) {
        self.beats = beats.max(0.0);
        self.previous = self.beats;
        self.jumps = self.jumps.wrapping_add(1);
    }

    pub fn start(&mut self) {
        self.playing = true;
    }

    /// Stops and goes back to the start.
    pub fn stop(&mut self) {
        self.playing = false;
        self.set_beats(0.0);
    }

    /// The source used in the last frame.
    pub fn effective_source(&self) -> ClockSource {
        self.effective
    }

    /// One tap of tap tempo at `now` (seconds). From the second tap the tempo
    /// is the mean of the intervals and the beat falls on the tap.
    pub fn tap(&mut self, now: f64) {
        if self.taps.back().is_some_and(|last| now - last > 2.0 || now < *last) {
            self.taps.clear();
        }
        self.taps.push_back(now);
        while self.taps.len() > 8 {
            self.taps.pop_front();
        }
        if self.taps.len() >= 2 {
            let first = self.taps.front().copied().unwrap_or(now);
            let interval = (now - first) / (self.taps.len() - 1) as f64;
            if interval > 0.0 {
                self.set_bpm(60.0 / interval);
            }
            self.source = ClockSource::Internal;
            self.follow_analysis = false;
            self.playing = true;
            // A small correction of the phase, not a jump of the position.
            self.beats = self.beats.round().max(0.0);
            self.previous = self.beats;
        }
    }

    pub fn tap_count(&self) -> usize {
        self.taps.len()
    }

    /// A MIDI clock pulse (24 per beat) received at `now`. Senders keep
    /// pulsing while stopped (so the tempo is known before Start): the
    /// tempo follows every pulse, the position only while running.
    pub fn midi_pulse(&mut self, now: f64) {
        let midi = &mut self.midi;
        if let Some(last) = midi.last_pulse {
            let interval = now - last;
            if interval > 0.0 && interval < 0.25 {
                midi.intervals.push_back(interval);
                while midi.intervals.len() > 48 {
                    midi.intervals.pop_front();
                }
            } else if interval >= 0.25 {
                // A pause: the old tempo says nothing about the new one.
                midi.intervals.clear();
            }
        }
        midi.last_pulse = Some(now);
        midi.recent.push_back(now);
        while midi.recent.front().is_some_and(|first| now - first > 1.0) {
            midi.recent.pop_front();
        }
        if midi.running {
            if midi.armed {
                midi.armed = false;
            } else {
                midi.position += 1;
            }
        }
        if self.source == ClockSource::MidiClock && self.midi.intervals.len() >= 2 {
            let mean = self.midi.intervals.iter().sum::<f64>() / self.midi.intervals.len() as f64;
            self.set_bpm(60.0 / (mean * MIDI_PPQN));
        }
    }

    /// MIDI Start: from the first beat, following the MIDI clock.
    pub fn midi_start(&mut self) {
        self.midi.position = 0;
        self.midi.running = true;
        self.midi.armed = true;
        self.source = ClockSource::MidiClock;
        self.playing = true;
        self.set_beats(0.0);
    }

    /// MIDI Continue: from the current song position.
    pub fn midi_continue(&mut self) {
        self.midi.running = true;
        self.midi.armed = true;
        self.source = ClockSource::MidiClock;
        self.playing = true;
        self.set_beats(self.midi.position as f64 / MIDI_PPQN);
    }

    /// MIDI Stop: the position stays where it is (Continue goes on from it).
    pub fn midi_stop(&mut self) {
        self.midi.running = false;
        self.midi.armed = false;
        if self.source == ClockSource::MidiClock {
            self.playing = false;
        }
    }

    /// Song Position Pointer, in sixteenth notes (6 pulses each).
    pub fn midi_song_position(&mut self, sixteenths: u16) {
        self.midi.position = u64::from(sixteenths) * 6;
        if self.source == ClockSource::MidiClock {
            self.set_beats(self.midi.position as f64 / MIDI_PPQN);
        }
    }

    /// MIDI clock pulses received in the last second before `now`.
    pub fn midi_pulse_rate(&self, now: f64) -> u32 {
        self.midi.recent.iter().filter(|time| now - **time <= 1.0).count() as u32
    }

    /// The MIDI transport runs (Start or Continue without Stop).
    pub fn midi_running(&self) -> bool {
        self.midi.running
    }

    /// Advances by `dt` seconds of real time at time `now`. `music` is the
    /// music player's anchor (position in beats, tempo);
    /// `analysis` the estimated tempo, its confidence and the last kick.
    pub fn advance(&mut self, dt: f64, now: f64, music: Option<(f64, f64)>, analysis: Option<(f64, f64, Option<f64>)>) {
        self.previous = self.beats;
        if !self.playing {
            self.effective = self.source;
            return;
        }
        let dt = dt.clamp(0.0, 0.5);
        if let Some((beats, bpm)) = music.filter(|_| self.source != ClockSource::MidiClock) {
            let expected = self.beats + dt * self.bpm / 60.0;
            self.effective = ClockSource::Music;
            self.set_bpm(bpm);
            // A new track (or a jump in it) moves the position by itself.
            if (beats - expected).abs() > 0.5 {
                self.jumps = self.jumps.wrapping_add(1);
            }
            self.beats = beats;
            return;
        }
        match self.source {
            ClockSource::MidiClock => {
                self.effective = ClockSource::MidiClock;
                let base = self.midi.position as f64 / MIDI_PPQN;
                // Between pulses the position moves at the tempo, never past
                // the next pulse; before the first pulse after Start it waits.
                let moving = self.midi.running && !self.midi.armed;
                let between = self
                    .midi
                    .last_pulse
                    .filter(|_| moving)
                    .map_or(0.0, |last| ((now - last) / self.seconds_per_beat()).clamp(0.0, 1.0 / MIDI_PPQN));
                self.beats = (base + between).max(self.beats);
            }
            ClockSource::Analysis | ClockSource::Internal | ClockSource::Music => {
                let follow = self.source == ClockSource::Analysis || self.follow_analysis;
                let locked = analysis.filter(|(bpm, confidence, _)| follow && *bpm > 0.0 && *confidence >= 0.35);
                if let Some((bpm, _, kick)) = locked {
                    self.effective = ClockSource::Analysis;
                    // Tempo: slide towards the estimate.
                    let rate = (dt * 2.0).min(1.0);
                    self.set_bpm(self.bpm + (bpm - self.bpm) * rate);
                    self.beats += dt * self.bpm / 60.0;
                    // Phase: a new kick pulls the nearest beat a quarter of the way.
                    if kick.is_some() && kick != self.last_kick {
                        let error = self.beats - self.beats.round();
                        self.beats -= error * 0.25;
                    }
                    self.last_kick = kick;
                } else {
                    self.effective = ClockSource::Internal;
                    self.beats += dt * self.bpm / 60.0;
                }
            }
        }
    }

    pub fn state(&self) -> ClockState {
        ClockState {
            bpm: self.bpm,
            beats_per_bar: self.beats_per_bar,
            playing: self.playing,
            beats: self.beats,
            bar: self.bar(),
            beat_in_bar: self.beat_in_bar(),
            phase: self.phase(),
            source: self.effective,
            follow_analysis: self.follow_analysis,
            taps: self.taps.len() as u32,
        }
    }

    /// Applies a [`oxide_protocol::live::ClockSet`].
    pub fn apply(&mut self, set: &oxide_protocol::live::ClockSet) {
        if let Some(bpm) = set.bpm {
            self.set_bpm(bpm);
        }
        if let Some(beats_per_bar) = set.beats_per_bar {
            self.beats_per_bar = beats_per_bar.clamp(1, 32);
        }
        if let Some(source) = set.source {
            self.source = source;
        }
        if let Some(follow) = set.follow_analysis {
            self.follow_analysis = follow;
        }
        if let Some(beats) = set.beats {
            self.set_beats(beats);
        }
        match set.playing {
            Some(true) => self.start(),
            Some(false) => self.stop(),
            None => {}
        }
    }
}

/// `PreUpdate`, after the analysis.
pub(crate) fn advance_clock(
    mut clock: ResMut<MusicClock>,
    time: Res<Time<Real>>,
    music: Res<MusicPlayer>,
    analysis: Res<AudioAnalysis>,
) {
    let now = time.elapsed_secs_f64();
    let anchor = music.clock_anchor(now);
    let kick = analysis.bus(&analysis.bpm_bus).and_then(|bus| (bus.since_kick < crate::analysis::NO_KICK).then(|| now - f64::from(bus.since_kick)));
    let estimate = Some((f64::from(analysis.bpm), f64::from(analysis.bpm_confidence), kick.map(|k| (k * 100.0).round() / 100.0)));
    clock.advance(time.delta_secs_f64(), now, anchor, estimate);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(clock: &mut MusicClock, seconds: f64, step: f64) {
        let mut now = 0.0;
        while now < seconds - 1e-9 {
            now += step;
            clock.advance(step, now, None, None);
        }
    }

    #[test]
    fn counts_beats_and_bars() {
        let mut clock = MusicClock::default();
        run(&mut clock, 2.25, 0.25);
        // 120 BPM: 2 beats a second.
        assert!((clock.beats() - 4.5).abs() < 1e-9);
        assert_eq!(clock.bar(), 1);
        assert_eq!(clock.beat_in_bar(), 0);
        assert!((clock.phase() - 0.5).abs() < 1e-9);
        assert!((clock.next_bar() - 8.0).abs() < 1e-9);
        assert!((clock.seconds_until(8.0) - 1.75).abs() < 1e-9);
    }

    #[test]
    fn edges_fire_once() {
        let mut clock = MusicClock::default();
        let mut edges = 0;
        let mut now = 0.0;
        for _ in 0..60 {
            now += 1.0 / 60.0;
            clock.advance(1.0 / 60.0, now, None, None);
            if clock.crossed(1.0) {
                edges += 1;
            }
        }
        assert_eq!(edges, 2, "two beats in a second at 120 BPM");
    }

    #[test]
    fn tap_tempo_sets_bpm() {
        let mut clock = MusicClock::default();
        for i in 0..4 {
            clock.tap(10.0 + i as f64 * 0.5);
        }
        assert!((clock.bpm - 120.0).abs() < 1e-6);
        clock.tap(10.0 + 1.5 + 0.6);
        assert!(clock.bpm < 120.0);
        // A pause starts a new series.
        clock.tap(30.0);
        assert_eq!(clock.tap_count(), 1);
    }

    #[test]
    fn follows_music_anchor() {
        let mut clock = MusicClock::default();
        clock.advance(0.1, 0.1, Some((13.0, 100.0)), None);
        assert_eq!(clock.effective_source(), ClockSource::Music);
        assert!((clock.bpm - 100.0).abs() < 1e-9);
        assert!((clock.beats() - 13.0).abs() < 1e-9);
        assert_eq!(clock.jumps, 1);
        // Moving with the tempo is not a jump; the lead-in of a track is negative.
        clock.advance(0.1, 0.2, Some((13.0 + 1.0 / 6.0, 100.0)), None);
        assert_eq!(clock.jumps, 1);
        clock.advance(0.1, 0.3, Some((-1.5, 100.0)), None);
        assert_eq!(clock.jumps, 2);
        assert_eq!(clock.bar(), -1);
    }

    fn pulses(clock: &mut MusicClock, count: usize, bpm: f64, now: &mut f64) {
        let interval = 60.0 / (bpm * MIDI_PPQN);
        for _ in 0..count {
            *now += interval;
            clock.midi_pulse(*now);
        }
    }

    #[test]
    fn midi_clock_drives_position() {
        let mut clock = MusicClock::default();
        let mut now = 0.0;
        clock.midi_start();
        // The first pulse after Start is the first beat; 48 more are two beats.
        pulses(&mut clock, 49, 90.0, &mut now);
        clock.advance(0.0, now, None, None);
        assert!((clock.bpm - 90.0).abs() < 0.1, "{}", clock.bpm);
        assert!((clock.beats() - 2.0).abs() < 1e-6, "{}", clock.beats());
        clock.midi_stop();
        assert!(!clock.playing);
    }

    #[test]
    fn midi_stop_continue_and_song_position() {
        let mut clock = MusicClock::default();
        let mut now = 0.0;
        // Pulses before Start give the tempo, not a position.
        pulses(&mut clock, 24, 120.0, &mut now);
        clock.midi_start();
        assert_eq!(clock.beats(), 0.0);
        pulses(&mut clock, 25, 120.0, &mut now);
        clock.advance(0.0, now, None, None);
        assert!((clock.beats() - 1.0).abs() < 1e-6, "{}", clock.beats());
        assert!((clock.bpm - 120.0).abs() < 0.1);
        // Stop: pulses go on, the position does not.
        clock.midi_stop();
        pulses(&mut clock, 48, 120.0, &mut now);
        clock.advance(0.1, now, None, None);
        assert!((clock.beats() - 1.0).abs() < 1e-6, "stopped at {}", clock.beats());
        // Song position: bar 3 (32 sixteenths = 8 beats), then Continue.
        clock.midi_song_position(32);
        assert!((clock.beats() - 8.0).abs() < 1e-9);
        clock.midi_continue();
        assert!(clock.playing);
        pulses(&mut clock, 13, 120.0, &mut now);
        clock.advance(0.0, now, None, None);
        assert!((clock.beats() - 8.5).abs() < 1e-6, "{}", clock.beats());
        assert!((47..=49).contains(&clock.midi_pulse_rate(now)), "{}", clock.midi_pulse_rate(now));
        // Between pulses the position moves at the tempo, at most one pulse.
        clock.advance(0.5, now + 0.5, None, None);
        assert!((clock.beats() - (8.5 + 1.0 / MIDI_PPQN)).abs() < 1e-6, "{}", clock.beats());
    }

    #[test]
    fn analysis_pulls_tempo() {
        let mut clock = MusicClock { follow_analysis: true, ..default() };
        let mut now = 0.0;
        for _ in 0..600 {
            now += 1.0 / 60.0;
            clock.advance(1.0 / 60.0, now, None, Some((128.0, 0.9, None)));
        }
        assert!((clock.bpm - 128.0).abs() < 0.5, "{}", clock.bpm);
        assert_eq!(clock.effective_source(), ClockSource::Analysis);
    }
}
