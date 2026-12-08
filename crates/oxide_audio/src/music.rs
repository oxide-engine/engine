//! The music player of the game (`docs/live.md`, "Tra un livello e l'altro").
//!
//! Music is not an entity of the level: an `AudioEmitter` dies with its
//! level, a soundtrack (or a live set) must not. [`MusicPlayer`] is a
//! resource that plays tracks of the Content on the `Music` bus:
//!
//! - `play` replaces the current track (with an optional fade);
//! - a fade longer than zero is a crossfade: the old track fades out while
//!   the new one fades in;
//! - `at: next_beat | next_bar` queues the track on the musical clock and
//!   starts it exactly on that beat (the start is scheduled in the audio
//!   thread with a sub-frame delay); `at: end` waits for the current track
//!   (or its current loop) to end.
//!
//! A track with a tempo (`bpm`) drives the [`crate::MusicClock`]: the clock
//! position comes from the playback position, so visuals stay on the beat of
//! the music across loops and crossfades.
//!
//! In the editor, music started during Play stops with Play, like emitters.

use std::io::Cursor;
use std::time::Duration;

use bevy::asset::LoadState;
use bevy::prelude::*;
use kira::sound::static_sound::StaticSoundSettings;
use kira::sound::streaming::{StreamingSoundData, StreamingSoundSettings};
use kira::{Decibels, StartTime, Tween};
pub use oxide_protocol::live::{MusicPlay, MusicState, MusicTrackState, Quantize};
use oxide_remote::editor::EditorState;

use crate::clip::{AudioClip, ClipData};
use crate::clock::MusicClock;
use crate::emitter::Voice;
use crate::AudioEngine;

/// The bus music plays on.
pub const MUSIC_BUS: &str = "Music";
/// A quantised start is handed to the audio thread this long before its beat.
const SCHEDULE_AHEAD_SECS: f64 = 0.2;
/// Fade used for "cuts", to avoid clicks.
const CUT_SECS: f32 = 0.01;

struct Track {
    request: MusicPlay,
    handle: Handle<AudioClip>,
    voice: Option<Voice>,
    duration: f64,
    /// Beat of the clock where the track's first beat falls.
    start_beats: f64,
    /// Seconds played since the start, loops included.
    played: f64,
    last_position: f64,
    sampled_at: f64,
    /// Started in the audio thread, maybe with a delay still running.
    scheduled_at: Option<f64>,
    /// The clock beat a quantised start waits for.
    target_beats: Option<f64>,
    generation: u64,
}

impl Track {
    fn new(request: MusicPlay, server: &AssetServer) -> Self {
        Self {
            handle: server.load(request.path.clone()),
            request,
            voice: None,
            duration: 0.0,
            start_beats: 0.0,
            played: 0.0,
            last_position: 0.0,
            sampled_at: 0.0,
            scheduled_at: None,
            target_beats: None,
            generation: 0,
        }
    }

    fn state(&self) -> MusicTrackState {
        MusicTrackState {
            path: self.request.path.clone(),
            position: self.last_position,
            duration: self.duration,
            bpm: self.request.bpm,
            looping: self.request.looping,
            pending: self.voice.is_none() || self.scheduled_at.is_some(),
        }
    }

    fn fade_out(&mut self, seconds: f32, start: StartTime) {
        if let Some(voice) = &mut self.voice {
            voice.stop_with(Tween { start_time: start, duration: Duration::from_secs_f32(seconds.max(CUT_SECS)), ..default() });
        }
    }
}

/// Commands for the music, from Rust, Tarsia (`music.*`) and the control API.
#[derive(Resource, Default)]
pub struct MusicPlayer {
    requests: Vec<Request>,
    current: Option<Track>,
    queued: Option<Track>,
    fading: Vec<Track>,
    error: Option<String>,
    /// Whether the current music was started during Play in the editor.
    started_in_play: bool,
}

enum Request {
    Play(MusicPlay),
    Stop(f32),
}

impl MusicPlayer {
    /// Plays a track (see [`MusicPlay`] for fade, quantisation and tempo).
    pub fn play(&mut self, request: MusicPlay) {
        self.requests.push(Request::Play(request));
    }

    /// Plays `path` now, looping, crossfading from the current track over `seconds`.
    pub fn crossfade(&mut self, path: impl Into<String>, seconds: f32, bpm: Option<f64>) {
        self.play(MusicPlay { path: path.into(), fade: seconds, bpm, looping: true, ..default() });
    }

    /// Plays `path` at the next beat, bar or at the end of the current track.
    pub fn queue(&mut self, path: impl Into<String>, at: Quantize, bpm: Option<f64>) {
        self.play(MusicPlay { path: path.into(), at, bpm, looping: true, ..default() });
    }

    pub fn stop(&mut self, fade: f32) {
        self.requests.push(Request::Stop(fade));
    }

    pub fn is_playing(&self) -> bool {
        self.current.as_ref().is_some_and(|track| track.voice.as_ref().is_some_and(Voice::is_alive))
    }

    pub fn current_path(&self) -> Option<&str> {
        self.current.as_ref().map(|track| track.request.path.as_str())
    }

    pub fn state(&self) -> MusicState {
        MusicState {
            current: self.current.as_ref().map(Track::state),
            queued: self.queued.as_ref().map(Track::state),
            fading: self.fading.len(),
            error: self.error.clone(),
        }
    }

    /// What the clock follows: seconds played (extrapolated to `now`), tempo
    /// and the beat of the track's start. Only for tracks with a tempo.
    pub fn clock_anchor(&self, now: f64) -> Option<(f64, f64, f64)> {
        let track = self.current.as_ref()?;
        let bpm = track.request.bpm?;
        let voice = track.voice.as_ref()?;
        if !voice.is_alive() || track.scheduled_at.is_some() {
            return None;
        }
        let since = (now - track.sampled_at).clamp(0.0, 0.1);
        Some((track.played + since, bpm, track.start_beats))
    }
}

/// `PostUpdate`, in the audio systems: requests, loading, quantised starts,
/// positions.
pub(crate) fn drive_music(
    mut engine: ResMut<AudioEngine>,
    mut player: ResMut<MusicPlayer>,
    clips: Res<Assets<AudioClip>>,
    server: Res<AssetServer>,
    clock: Res<MusicClock>,
    time: Res<Time<Real>>,
    editor: Option<Res<EditorState>>,
    mut was_playing: Local<bool>,
) {
    let now = time.elapsed_secs_f64();
    let player = &mut *player;
    // The end of Play in the editor stops what Play started.
    let playing = editor.as_ref().is_some_and(|editor| editor.playing);
    if std::mem::replace(&mut *was_playing, playing) && !playing && player.started_in_play {
        player.requests.push(Request::Stop(0.3));
        player.started_in_play = false;
    }
    for request in std::mem::take(&mut player.requests) {
        match request {
            Request::Stop(fade) => {
                for mut track in player.current.take().into_iter().chain(player.queued.take()) {
                    track.fade_out(fade, StartTime::Immediate);
                    player.fading.push(track);
                }
            }
            Request::Play(request) => {
                player.error = None;
                player.started_in_play = playing;
                let mut track = Track::new(request, &server);
                if track.request.at == Quantize::Now {
                    track.target_beats = None;
                    if let Some(mut old) = player.current.take() {
                        old.fade_out(track.request.fade, StartTime::Immediate);
                        player.fading.push(old);
                    }
                    player.queued = None;
                    track.start_beats = clock.beats();
                    player.current = Some(track);
                } else {
                    player.queued = Some(track);
                }
            }
        }
    }

    let inner = engine.inner.get();
    let generation = inner.tracks.generation;

    // Loading and starting the current track.
    let mut failed = None;
    if let Some(track) = &mut player.current {
        if track.voice.is_none() || track.generation != generation {
            match clips.get(&track.handle) {
                Some(clip) => {
                    let resume = if track.voice.is_some() { track.last_position } else { 0.0 };
                    match start(clip, inner.tracks.track_mut(MUSIC_BUS), &track.request, StartTime::Immediate, resume) {
                        Ok(voice) => {
                            track.voice = Some(voice);
                            track.duration = clip.duration.as_secs_f64();
                            track.generation = generation;
                            track.sampled_at = now;
                        }
                        Err(err) => failed = Some(format!("{}: {err}", track.request.path)),
                    }
                }
                None if matches!(server.load_state(&track.handle), LoadState::Failed(_)) => {
                    failed = Some(format!("cannot load the track {}", track.request.path));
                }
                None => {}
            }
        }
    }
    if let Some(error) = failed {
        player.error = Some(error);
        player.current = None;
    }

    // A queued track starts on its beat (scheduled a little ahead).
    if let Some(mut queued) = player.queued.take() {
        let mut keep = true;
        let mut started = false;
        match clips.get(&queued.handle) {
            Some(clip) => {
                let current_end = player.current.as_ref().and_then(|current| {
                    let voice = current.voice.as_ref()?;
                    if !voice.is_alive() {
                        return Some(0.0);
                    }
                    Some((current.duration - voice.position()).max(0.0))
                });
                let wait = match queued.request.at {
                    Quantize::Now => 0.0,
                    Quantize::End => current_end.unwrap_or(0.0),
                    Quantize::NextBeat | Quantize::NextBar => {
                        let at = queued.request.at;
                        let target = *queued.target_beats.get_or_insert_with(|| if at == Quantize::NextBeat { clock.next_beat() } else { clock.next_bar() });
                        if clock.playing { clock.seconds_until(target) } else { 0.0 }
                    }
                };
                if wait <= SCHEDULE_AHEAD_SECS {
                    keep = false;
                    let delay = StartTime::Delayed(Duration::from_secs_f64(wait));
                    match start(clip, inner.tracks.track_mut(MUSIC_BUS), &queued.request, delay, 0.0) {
                        Ok(voice) => {
                            queued.voice = Some(voice);
                            queued.duration = clip.duration.as_secs_f64();
                            queued.generation = generation;
                            queued.scheduled_at = Some(now + wait);
                            queued.sampled_at = now + wait;
                            queued.start_beats = queued.target_beats.unwrap_or_else(|| clock.beats() + wait / clock.seconds_per_beat());
                            if let Some(mut old) = player.current.take() {
                                old.fade_out(queued.request.fade, delay);
                                player.fading.push(old);
                            }
                            started = true;
                        }
                        Err(err) => player.error = Some(format!("{}: {err}", queued.request.path)),
                    }
                }
            }
            None if matches!(server.load_state(&queued.handle), LoadState::Failed(_)) => {
                player.error = Some(format!("cannot load the track {}", queued.request.path));
                keep = false;
            }
            None => {}
        }
        if started {
            player.current = Some(queued);
        } else if keep {
            player.queued = Some(queued);
        }
    }

    // Positions: seconds played through loops, for the clock.
    let mut finished = false;
    if let Some(track) = &mut player.current {
        if let Some(scheduled) = track.scheduled_at
            && now >= scheduled
        {
            track.scheduled_at = None;
            track.sampled_at = now;
        }
        if track.scheduled_at.is_none()
            && let Some(voice) = &track.voice
        {
            let position = voice.position();
            let mut delta = position - track.last_position;
            if delta < 0.0 {
                // Looped back to the start.
                delta += track.duration;
            }
            if voice.is_alive() {
                track.played += delta.max(0.0);
            }
            track.last_position = position;
            track.sampled_at = now;
            if !voice.is_alive() && !track.request.looping {
                finished = true;
            }
        }
    }
    if finished {
        player.current = None;
    }
    player.fading.retain(|track| track.voice.as_ref().is_some_and(Voice::is_alive) && track.generation == generation);
}

fn start(
    clip: &AudioClip,
    bus: Option<&mut kira::track::TrackHandle>,
    request: &MusicPlay,
    start_time: StartTime,
    position: f64,
) -> Result<Voice, String> {
    let bus = bus.ok_or("there is no Music bus")?;
    let volume = Decibels(request.volume_db.clamp(-60.0, 12.0));
    let fade = (request.fade > 0.0).then(|| Tween { start_time, duration: Duration::from_secs_f32(request.fade), ..default() });
    let voice = match &clip.data {
        ClipData::Static(data) => {
            let mut settings = StaticSoundSettings::new().volume(volume).start_time(start_time).start_position(position).fade_in_tween(fade);
            if request.looping {
                settings = settings.loop_region(..);
            }
            Voice::Static(bus.play(data.with_settings(settings)).map_err(|err| err.to_string())?)
        }
        ClipData::Streaming(bytes) => {
            let mut settings =
                StreamingSoundSettings::new().volume(volume).start_time(start_time).start_position(position).fade_in_tween(fade);
            if request.looping {
                settings = settings.loop_region(..);
            }
            let data = StreamingSoundData::from_cursor(Cursor::new(bytes.clone())).map_err(|err| err.to_string())?.with_settings(settings);
            Voice::Streaming(bus.play(data).map_err(|err| err.to_string())?)
        }
    };
    Ok(voice)
}
