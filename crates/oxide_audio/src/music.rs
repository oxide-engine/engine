//! The music player of the game (`docs/live.md`, "Between levels").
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
//! A track with an analysis (`<track>.oxbeat`, written by the import, see
//! [`crate::structure`]) drives the [`crate::MusicClock`] with its tempo and
//! beat grid: bar 0, beat 0 of the clock is the first downbeat of the track
//! when it starts now (the clock jumps there), and a track queued on the
//! next bar starts early by its lead-in so that its first downbeat lands on
//! that bar. Each loop starts on a new bar. `MusicPlay.bpm` overrides the
//! tempo; a track without analysis follows `bpm` alone, from its first
//! sample, as before. The clock position comes from the playback position,
//! so visuals stay on the beat across loops and crossfades.
//!
//! [`LevelMusic`] in a level starts its track with the level.
//!
//! In the editor, music started during Play stops with Play, like emitters.

use std::sync::Arc;
use std::time::Duration;

use bevy::asset::LoadState;
use bevy::prelude::*;
use kira::sound::static_sound::StaticSoundSettings;
#[cfg(not(target_arch = "wasm32"))]
use kira::sound::streaming::{StreamingSoundData, StreamingSoundSettings};
use kira::{Decibels, StartTime, Tween};
pub use oxide_protocol::live::{MusicPlay, MusicState, MusicTrackState, Quantize};
use oxide_protocol::track::{BeatGrid, TrackAnalysis, TrackPosition, analysis_path};
use oxide_remote::editor::EditorState;

use crate::clip::{AudioClip, ClipData};
use crate::clock::MusicClock;
use crate::emitter::Voice;
use crate::structure::TrackAnalysisAsset;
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
    /// The seconds that repeat when it loops ([`AudioClip::loop_range`]).
    looped: (f64, f64),
    /// Beat of the clock where the track's first downbeat falls (its first
    /// sample without an analysis).
    start_beats: f64,
    /// The analysis, from the clip and then from its own asset (corrections
    /// made while the game runs).
    analysis: Option<Arc<TrackAnalysis>>,
    analysis_handle: Option<Handle<TrackAnalysisAsset>>,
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
            looped: (0.0, 0.0),
            start_beats: 0.0,
            analysis: None,
            analysis_handle: None,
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
            bpm: self.bpm(),
            looping: self.request.looping,
            pending: self.voice.is_none() || self.scheduled_at.is_some(),
            analysed: self.analysis.is_some(),
            structure: self.analysis.as_ref().map(|analysis| analysis.position(self.last_position)),
        }
    }

    /// The beat grid: the analysis, with the request's tempo if it has one.
    fn grid(&self) -> Option<BeatGrid> {
        let mut grid = self.analysis.as_ref()?.grid();
        if let Some(bpm) = self.request.bpm {
            grid.bpm = bpm;
        }
        Some(grid)
    }

    /// The tempo in use.
    fn bpm(&self) -> Option<f64> {
        self.request.bpm.or_else(|| self.analysis.as_ref().map(|analysis| analysis.grid().bpm))
    }

    /// Seconds from the start of the audio to the first downbeat.
    fn lead_in(&self) -> f64 {
        self.grid().map_or(0.0, |grid| grid.first_downbeat().max(0.0))
    }

    /// Playback position in the current loop, extrapolated to `now`.
    fn position_at(&self, now: f64) -> f64 {
        self.last_position + (now - self.sampled_at).clamp(0.0, 0.1)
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

    /// What the clock follows: its position in beats at `now` and the
    /// tempo. Only for tracks with an analysis or a tempo.
    pub fn clock_anchor(&self, now: f64) -> Option<(f64, f64)> {
        let track = self.current.as_ref()?;
        let voice = track.voice.as_ref()?;
        if !voice.is_alive() || track.scheduled_at.is_some() {
            return None;
        }
        let since = (now - track.sampled_at).clamp(0.0, 0.1);
        match track.grid() {
            Some(grid) => {
                let per_second = grid.bpm / 60.0;
                // Loops so far; each one starts on a new bar.
                let turn = track.looped.1 - track.looped.0;
                let loops = if turn > 0.0 { ((track.played - track.last_position) / turn).round().max(0.0) } else { 0.0 };
                let loop_beats = loop_beats(turn * per_second, f64::from(grid.beats_per_bar.max(1)));
                let beats = track.start_beats + loops * loop_beats + (track.last_position + since - grid.first_downbeat()) * per_second;
                Some((beats, grid.bpm))
            }
            None => {
                let bpm = track.request.bpm?;
                Some((track.start_beats + (track.played + since) * bpm / 60.0, bpm))
            }
        }
    }

    /// Where the current track is in its structure (analysed tracks).
    pub fn structure(&self, now: f64) -> Option<TrackPosition> {
        let track = self.current.as_ref()?;
        let analysis = track.analysis.as_ref()?;
        let voice = track.voice.as_ref()?;
        if !voice.is_alive() || track.scheduled_at.is_some() {
            return None;
        }
        let mut position = analysis.position(track.position_at(now));
        if let Some(bpm) = track.request.bpm {
            // A tempo override rescales the beat counts.
            let scale = bpm / analysis.grid().bpm;
            position.beats_to_next *= scale;
            position.beats_to_drop = position.beats_to_drop.map(|b| b * scale);
        }
        Some(position)
    }

    /// The analysis of the current track.
    pub fn analysis(&self) -> Option<&Arc<TrackAnalysis>> {
        self.current.as_ref()?.analysis.as_ref()
    }
}

/// `PostUpdate`, in the audio systems: requests, loading, quantised starts,
/// positions.
pub(crate) fn drive_music(
    mut engine: ResMut<AudioEngine>,
    mut player: ResMut<MusicPlayer>,
    clips: Res<Assets<AudioClip>>,
    analyses: Res<Assets<TrackAnalysisAsset>>,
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
                    let fresh = track.voice.is_none();
                    let resume = if fresh { 0.0 } else { track.last_position };
                    match start(clip, inner.tracks.track_mut(MUSIC_BUS), &track.request, StartTime::Immediate, resume) {
                        Ok(voice) => {
                            if fresh {
                                attach_analysis(track, clip, &server);
                                // An analysed track restarts the clock: its
                                // first downbeat is bar 0, beat 0.
                                if track.analysis.is_some() {
                                    track.start_beats = 0.0;
                                }
                            }
                            track.voice = Some(voice);
                            track.duration = clip.duration.as_secs_f64();
                            track.looped = clip.loop_range();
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
                if queued.analysis.is_none() && queued.analysis_handle.is_none() {
                    attach_analysis(&mut queued, clip, &server);
                }
                let current_end = player.current.as_ref().and_then(|current| {
                    let voice = current.voice.as_ref()?;
                    if !voice.is_alive() {
                        return Some(0.0);
                    }
                    let end = if current.request.looping { current.looped.1 } else { current.duration };
                    Some((end - voice.position()).max(0.0))
                });
                let wait = match queued.request.at {
                    Quantize::Now => 0.0,
                    Quantize::End => current_end.unwrap_or(0.0),
                    Quantize::NextBeat | Quantize::NextBar => {
                        let at = queued.request.at;
                        // The audio starts its lead-in early, so its first
                        // downbeat lands on the beat (or bar); a later one if
                        // that one is too close.
                        let lead = queued.lead_in();
                        let target = *queued.target_beats.get_or_insert_with(|| {
                            let step = if at == Quantize::NextBeat { 1.0 } else { f64::from(clock.beats_per_bar.max(1)) };
                            let mut target = if at == Quantize::NextBeat { clock.next_beat() } else { clock.next_bar() };
                            while clock.playing && clock.seconds_until(target) < lead {
                                target += step;
                            }
                            target
                        });
                        if clock.playing { (clock.seconds_until(target) - lead).max(0.0) } else { 0.0 }
                    }
                };
                if wait <= SCHEDULE_AHEAD_SECS {
                    keep = false;
                    let delay = StartTime::Delayed(Duration::from_secs_f64(wait));
                    match start(clip, inner.tracks.track_mut(MUSIC_BUS), &queued.request, delay, 0.0) {
                        Ok(voice) => {
                            queued.voice = Some(voice);
                            queued.duration = clip.duration.as_secs_f64();
                            queued.looped = clip.loop_range();
                            queued.generation = generation;
                            queued.scheduled_at = Some(now + wait);
                            queued.sampled_at = now + wait;
                            queued.start_beats = queued.target_beats.unwrap_or_else(|| {
                                // At the end of the track: an analysed one starts a new bar count.
                                if queued.analysis.is_some() { 0.0 } else { clock.beats() + wait / clock.seconds_per_beat() }
                            });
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

    // Corrections of the analysis made while the game runs.
    for track in player.current.iter_mut().chain(player.queued.iter_mut()) {
        if let Some(asset) = track.analysis_handle.as_ref().and_then(|handle| analyses.get(handle))
            && track.analysis.as_ref().is_none_or(|current| !Arc::ptr_eq(current, &asset.0))
        {
            track.analysis = Some(asset.0.clone());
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
                // Looped back.
                delta += track.looped.1 - track.looped.0;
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

/// The analysis read with the clip, and its own asset (followed for
/// corrections) when there is one.
fn attach_analysis(track: &mut Track, clip: &AudioClip, server: &AssetServer) {
    if let Some(analysis) = &clip.analysis {
        track.analysis = Some(analysis.clone());
        if track.analysis_handle.is_none() {
            track.analysis_handle = Some(server.load(analysis_path(&track.request.path)));
        }
    }
}

/// The music of a level: its track starts when the level does (when the
/// game runs; in the editor at Play), crossfading from what plays. A track
/// that is already playing goes on.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default)]
pub struct LevelMusic {
    /// Content path of the track.
    pub track: String,
    /// Fade-in and crossfade, seconds.
    pub fade: f32,
    pub looping: bool,
    pub volume_db: f32,
}

impl Default for LevelMusic {
    fn default() -> Self {
        Self { track: String::new(), fade: 0.5, looping: true, volume_db: 0.0 }
    }
}

impl LevelMusic {
    pub const TYPE_PATH: &'static str = "oxide_audio::music::LevelMusic";
}

/// `Update`: starts the music of the level when it appears while the game
/// runs, or when Play starts.
pub(crate) fn play_level_music(
    mut player: ResMut<MusicPlayer>,
    levels: Query<Ref<LevelMusic>>,
    editor: Option<Res<EditorState>>,
    mut was_running: Local<bool>,
) {
    let running = editor.as_ref().is_none_or(|editor| editor.playing);
    let started = running && !*was_running;
    *was_running = running;
    if !running {
        return;
    }
    let Some(music) = levels.iter().find(|music| !music.track.is_empty() && (started || music.is_added() || music.is_changed())) else { return };
    let playing = player.current_path() == Some(music.track.as_str()) && player.is_playing();
    let queued = player.queued.as_ref().is_some_and(|track| track.request.path == music.track);
    let requested = player.requests.iter().any(|request| matches!(request, Request::Play(play) if play.path == music.track));
    if playing || queued || requested {
        return;
    }
    player.play(MusicPlay { path: music.track.clone(), fade: music.fade, looping: music.looping, volume_db: music.volume_db, ..default() });
}

/// Beats the clock gains at every turn of a loop of `beats`: a loop that is
/// not made of whole bars starts again on a new one.
fn loop_beats(beats: f64, bar: f64) -> f64 {
    (beats / bar - 0.02).ceil().max(0.0) * bar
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
                settings = settings.loop_region(clip.looped());
            }
            Voice::Static(bus.play(data.with_settings(settings)).map_err(|err| err.to_string())?)
        }
        #[cfg(not(target_arch = "wasm32"))]
        ClipData::Streaming(bytes) => {
            let mut settings =
                StreamingSoundSettings::new().volume(volume).start_time(start_time).start_position(position).fade_in_tween(fade);
            if request.looping {
                settings = settings.loop_region(clip.looped());
            }
            let data = StreamingSoundData::from_cursor(std::io::Cursor::new(bytes.clone())).map_err(|err| err.to_string())?.with_settings(settings);
            Voice::Streaming(bus.play(data).map_err(|err| err.to_string())?)
        }
    };
    Ok(voice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_keeps_the_bars() {
        assert_eq!(loop_beats(32.0, 4.0), 32.0);
        // Rounding in the seconds of the region does not add a bar.
        assert_eq!(loop_beats(32.00001, 4.0), 32.0);
        assert_eq!(loop_beats(31.99999, 4.0), 32.0);
        assert_eq!(loop_beats(33.0, 4.0), 36.0);
    }

    #[test]
    fn play_level_music_has_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(play_level_music).initialize(&mut world);
    }

    #[test]
    fn level_music_starts_its_track_once() {
        let mut app = App::new();
        app.init_resource::<MusicPlayer>().add_systems(Update, play_level_music);
        app.world_mut().spawn(LevelMusic { track: "audio/a.ogg".into(), ..default() });
        app.update();
        app.update();
        let player = app.world().resource::<MusicPlayer>();
        assert_eq!(player.requests.len(), 1);
    }
}
