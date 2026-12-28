//! Emitters, listener and one-shot sounds.
//!
//! An [`AudioEmitter`] is a component of the scene (it is saved, edited
//! in the inspector): Content clip, bus, volume, pitch, loop, autoplay and,
//! if spatial, distances and attenuation curve. Each spatial emitter plays
//! on a kira spatial track that is a child of its bus: kira does attenuation and
//! panning in the audio thread, the game only updates positions and Doppler.
//!
//! One-shot sounds (steps, shots) are requested with the [`PlaySound`] message:
//! no entity, the voice goes away when it finishes.

use bevy::platform::cell::SyncCell;
use bevy::prelude::*;
use kira::listener::ListenerId;
use kira::sound::static_sound::StaticSoundSettings;
#[cfg(not(target_arch = "wasm32"))]
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle, StreamingSoundSettings};
use kira::sound::static_sound::StaticSoundHandle;
use kira::sound::PlaybackState;
use kira::track::{SpatialTrackBuilder, SpatialTrackHandle, TrackHandle};
use kira::{Decibels, Easing, PlaybackRate, Tween};
use std::time::Duration;

use crate::clip::{AudioClip, ClipData};

/// A sound source in the scene.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, Debug)]
#[require(Transform, EmitterPlayback)]
pub struct AudioEmitter {
    /// Clip in the Content (`audio/step.ogg`).
    pub clip: String,
    /// Mixer bus (`Music`, `SFX`, `UI`, `Voice` or a custom one).
    pub bus: String,
    /// Gain in decibels.
    pub volume_db: f32,
    /// Playback speed (1 = original, 2 = an octave up).
    pub pitch: f32,
    pub looping: bool,
    /// Starts by itself when the clip is ready (in the editor only during Play).
    pub autoplay: bool,
    /// Positioned in the world: attenuation with distance, panning, Doppler.
    pub spatial: bool,
    /// Up to this distance (m) the volume is full.
    pub min_distance: f32,
    /// From this distance (m) onwards it is silence.
    pub max_distance: f32,
    /// How the volume drops between the two distances.
    pub falloff: Falloff,
    /// How much the sound shifts between the ears according to the direction
    /// (0 = mono in the centre, 1 = all to one side).
    pub panning: f32,
    /// Intensity of the Doppler effect (0 = off, 1 = physical).
    pub doppler: f32,
}

impl Default for AudioEmitter {
    fn default() -> Self {
        Self {
            clip: String::new(),
            bus: "SFX".to_owned(),
            volume_db: 0.0,
            pitch: 1.0,
            looping: false,
            autoplay: true,
            spatial: true,
            min_distance: 1.0,
            max_distance: 30.0,
            falloff: Falloff::Linear,
            panning: 0.75,
            doppler: 1.0,
        }
    }
}

impl AudioEmitter {
    pub fn new(clip: impl Into<String>) -> Self {
        Self { clip: clip.into(), ..default() }
    }

    pub fn music(clip: impl Into<String>) -> Self {
        Self { clip: clip.into(), bus: "Music".to_owned(), looping: true, spatial: false, ..default() }
    }

    pub fn with_bus(mut self, bus: impl Into<String>) -> Self {
        self.bus = bus.into();
        self
    }

    /// The fields that, if they change, require restarting the voice.
    fn structure(&self) -> (String, String, bool, bool, u32, u32, Falloff, u32) {
        (
            self.clip.clone(),
            self.bus.clone(),
            self.looping,
            self.spatial,
            self.min_distance.to_bits(),
            self.max_distance.to_bits(),
            self.falloff,
            self.panning.to_bits(),
        )
    }
}

/// Volume curve between minimum and maximum distance. Kira applies it in
/// decibels: `Linear` drops by a fixed number of dB per metre.
#[derive(Reflect, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[reflect(Debug, Default)]
pub enum Falloff {
    #[default]
    Linear,
    /// Stays loud for a long time and drops near the maximum distance.
    Gentle,
    /// Drops immediately as soon as you move away from the minimum distance.
    Steep,
    /// No attenuation (only panning).
    Constant,
}

impl Falloff {
    fn easing(self) -> Option<Easing> {
        match self {
            Self::Linear => Some(Easing::Linear),
            Self::Gentle => Some(Easing::OutPowi(2)),
            Self::Steep => Some(Easing::InPowi(2)),
            Self::Constant => None,
        }
    }

    /// Gain in dB at a distance: the same formula as kira (for tests,
    /// for the editor and for the state read via BRP).
    pub fn gain_db(self, distance: f32, min: f32, max: f32) -> f32 {
        let Some(easing) = self.easing() else { return 0.0 };
        let span = (max - min).max(1e-3);
        let relative = ((distance - min) / span).clamp(0.0, 1.0);
        let x = f64::from(1.0 - relative);
        let eased = match easing {
            Easing::InPowi(n) => x.powi(n),
            Easing::OutPowi(n) => 1.0 - (1.0 - x).powi(n),
            _ => x,
        } as f32;
        Decibels::SILENCE.0 * (1.0 - eased)
    }
}

/// Who listens. Without one, the game's active 3D camera listens (in the editor,
/// outside Play, the editor camera).
#[derive(Component, Reflect, Clone, Copy, Debug, Default)]
#[reflect(Component, Default)]
pub struct AudioListener;

/// The playback state of an emitter, added automatically. Read it to
/// know whether it is playing; command it with [`AudioEmitterCommand`] or the methods.
#[derive(Component)]
pub struct EmitterPlayback {
    /// Playing now.
    pub playing: bool,
    /// The clip does not load or does not decode.
    pub error: Option<String>,
    /// Speed ratio due to Doppler.
    pub doppler: f32,
    /// Distance from the listener at the last update.
    pub distance: Option<f32>,
    pub(crate) voice: SyncCell<VoiceSlot>,
    pub(crate) request: Option<bool>,
}

impl Default for EmitterPlayback {
    fn default() -> Self {
        Self { playing: false, error: None, doppler: 1.0, distance: None, voice: SyncCell::new(VoiceSlot::default()), request: None }
    }
}

impl EmitterPlayback {
    pub fn play(&mut self) {
        self.request = Some(true);
    }

    pub fn stop(&mut self) {
        self.request = Some(false);
    }
}

#[derive(Default)]
pub(crate) struct VoiceSlot {
    clip: Option<Handle<AudioClip>>,
    clip_path: String,
    voice: Option<Voice>,
    track: Option<SpatialTrackHandle>,
    generation: u64,
    structure: Option<(String, String, bool, bool, u32, u32, Falloff, u32)>,
    applied_volume: f32,
    applied_rate: f64,
    last_position: Option<Vec3>,
    pub(crate) autoplayed: bool,
    /// A Play requested before the clip was ready.
    pending_play: bool,
    /// Where the voice was when its markers were last looked at.
    markers_at: f64,
}

/// Command to an emitter.
#[derive(Message, Clone, Copy, Debug)]
pub struct AudioEmitterCommand {
    pub entity: Entity,
    pub play: bool,
}

/// An emitter has reached a marker of its clip (waveform editor): a step, a
/// hit, a word. Sent once for every time the sound goes past it.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct AudioMarker {
    pub entity: Entity,
    /// Content path of the clip.
    pub clip: String,
    /// Name of the marker.
    pub name: String,
}

/// The markers between two positions of a voice; `looped` is the part that
/// repeats, for when the sound went back.
fn markers_passed<'a>(clip: &'a AudioClip, from: f64, to: f64, looped: (f64, f64)) -> impl Iterator<Item = &'a str> {
    let wrapped = to < from;
    let in_order = move |at: f64| if wrapped { at > from && at < looped.1 } else { at > from && at <= to };
    let again = move |at: f64| wrapped && at >= looped.0 && at <= to;
    let of = move |test: Box<dyn Fn(f64) -> bool>| clip.markers().iter().filter(move |marker| test(marker.at)).map(|marker| marker.name.as_str());
    of(Box::new(in_order)).chain(of(Box::new(again)))
}

pub(crate) fn report_markers(
    clips: Res<Assets<AudioClip>>,
    mut emitters: Query<(Entity, &AudioEmitter, &mut EmitterPlayback)>,
    mut messages: MessageWriter<AudioMarker>,
) {
    for (entity, emitter, mut playback) in &mut emitters {
        if !playback.playing {
            continue;
        }
        let slot = playback.bypass_change_detection().voice.get();
        let (Some(voice), Some(clip)) = (&slot.voice, slot.clip.as_ref().and_then(|handle| clips.get(handle))) else { continue };
        if clip.markers().is_empty() {
            continue;
        }
        let now = voice.position();
        let from = std::mem::replace(&mut slot.markers_at, now);
        messages.write_batch(markers_passed(clip, from, now, clip.loop_range()).map(|name| AudioMarker { entity, clip: emitter.clip.clone(), name: name.to_owned() }));
    }
}

/// Plays a clip once (or in a loop until the bus is stopped): steps,
/// hits, interface.
#[derive(Message, Clone, Debug)]
pub struct PlaySound {
    pub clip: Handle<AudioClip>,
    pub bus: String,
    /// With a position the sound is spatial, with the given distances.
    pub position: Option<Vec3>,
    pub min_distance: f32,
    pub max_distance: f32,
    pub volume_db: f32,
    pub pitch: f32,
    pub looping: bool,
}

impl PlaySound {
    pub fn new(clip: Handle<AudioClip>, bus: impl Into<String>) -> Self {
        Self { clip, bus: bus.into(), position: None, min_distance: 1.0, max_distance: 30.0, volume_db: 0.0, pitch: 1.0, looping: false }
    }

    pub fn at(mut self, position: Vec3) -> Self {
        self.position = Some(position);
        self
    }

    pub fn volume_db(mut self, volume_db: f32) -> Self {
        self.volume_db = volume_db;
        self
    }

    pub fn pitch(mut self, pitch: f32) -> Self {
        self.pitch = pitch;
        self
    }
}

pub(crate) enum Voice {
    Static(StaticSoundHandle),
    /// Not in a browser: there every clip is decoded whole.
    #[cfg(not(target_arch = "wasm32"))]
    Streaming(StreamingSoundHandle<kira::sound::FromFileError>),
}

impl Voice {
    pub fn state(&self) -> PlaybackState {
        match self {
            Self::Static(h) => h.state(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.state(),
        }
    }

    pub fn is_alive(&self) -> bool {
        !matches!(self.state(), PlaybackState::Stopped)
    }

    fn set_volume(&mut self, db: f32, tween: Tween) {
        match self {
            Self::Static(h) => h.set_volume(Decibels(db), tween),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.set_volume(Decibels(db), tween),
        }
    }

    fn set_rate(&mut self, rate: f64, tween: Tween) {
        match self {
            Self::Static(h) => h.set_playback_rate(PlaybackRate(rate), tween),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.set_playback_rate(PlaybackRate(rate), tween),
        }
    }

    pub fn stop(&mut self) {
        let tween = Tween { duration: Duration::from_millis(30), ..Default::default() };
        self.stop_with(tween);
    }

    /// Stops with a fade (that can start later, `tween.start_time`).
    pub fn stop_with(&mut self, tween: Tween) {
        match self {
            Self::Static(h) => h.stop(tween),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.stop(tween),
        }
    }

    /// Playback position in seconds.
    pub fn position(&self) -> f64 {
        match self {
            Self::Static(h) => h.position(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Streaming(h) => h.position(),
        }
    }
}

/// Where and how to play a voice.
pub(crate) struct VoiceSpec {
    pub volume_db: f32,
    pub rate: f64,
    pub looping: bool,
    pub spatial: Option<(Vec3, SpatialTrackBuilder)>,
}

/// Starts a voice on a bus. Answers with the voice and, if spatial, its track.
pub(crate) fn start_voice(
    clip: &AudioClip,
    bus: &mut TrackHandle,
    listener: ListenerId,
    spec: VoiceSpec,
) -> Result<(Voice, Option<SpatialTrackHandle>), String> {
    let mut track = match spec.spatial {
        Some((position, builder)) => {
            Some(bus.add_spatial_sub_track(listener, mint(position), builder).map_err(|err| err.to_string())?)
        }
        None => None,
    };
    let volume = Decibels(spec.volume_db.clamp(-60.0, 24.0));
    let rate = PlaybackRate(spec.rate.clamp(0.05, 8.0));
    let voice = match &clip.data {
        ClipData::Static(data) => {
            let mut settings = StaticSoundSettings::new().volume(volume).playback_rate(rate);
            if spec.looping {
                settings = settings.loop_region(clip.looped());
            }
            let data = data.with_settings(settings);
            Voice::Static(match &mut track {
                Some(track) => track.play(data),
                None => bus.play(data),
            }
            .map_err(|err| err.to_string())?)
        }
        #[cfg(not(target_arch = "wasm32"))]
        ClipData::Streaming(bytes) => {
            let mut settings = StreamingSoundSettings::new().volume(volume).playback_rate(rate);
            if spec.looping {
                settings = settings.loop_region(clip.looped());
            }
            let data = StreamingSoundData::from_cursor(std::io::Cursor::new(bytes.clone())).map_err(|err| err.to_string())?.with_settings(settings);
            Voice::Streaming(match &mut track {
                Some(track) => track.play(data),
                None => bus.play(data),
            }
            .map_err(|err| err.to_string())?)
        }
    };
    Ok((voice, track))
}

/// A point of the world for kira, whose space is right-handed: in the engine's
/// numbers left and right would change places (`oxide_axes`).
pub(crate) fn mint(v: Vec3) -> mint::Vector3<f32> {
    let v = oxide_axes::y_up::point_back(v);
    mint::Vector3 { x: v.x, y: v.y, z: v.z }
}

pub(crate) fn spatial_builder(min: f32, max: f32, falloff: Falloff, panning: f32) -> SpatialTrackBuilder {
    let min = min.max(0.0);
    let max = max.max(min + 0.01);
    SpatialTrackBuilder::new()
        .distances(min..=max)
        .attenuation_function(falloff.easing())
        .spatialization_strength(panning.clamp(0.0, 1.0))
        .sound_capacity(4)
        .sub_track_capacity(0)
}

/// Speed of sound (m/s).
const SPEED_OF_SOUND: f32 = 343.0;

/// Doppler speed ratio between a source and a listener that are moving.
pub fn doppler_ratio(source: Vec3, source_velocity: Vec3, listener: Vec3, listener_velocity: Vec3, strength: f32) -> f32 {
    if strength <= 0.0 {
        return 1.0;
    }
    let to_listener = (listener - source).normalize_or_zero();
    if to_listener == Vec3::ZERO {
        return 1.0;
    }
    // Approach components: positive if they move towards each other.
    let source_closing = (source_velocity.dot(to_listener) * strength).clamp(-SPEED_OF_SOUND * 0.5, SPEED_OF_SOUND * 0.5);
    let listener_closing = (-listener_velocity.dot(to_listener) * strength).clamp(-SPEED_OF_SOUND * 0.5, SPEED_OF_SOUND * 0.5);
    ((SPEED_OF_SOUND + listener_closing) / (SPEED_OF_SOUND - source_closing)).clamp(0.5, 2.0)
}

/// What the emitters system knows about the listener in this frame.
#[derive(Clone, Copy)]
pub(crate) struct ListenerFrame {
    pub id: ListenerId,
    pub position: Vec3,
    pub velocity: Vec3,
    /// Nobody else listens: with more players a sound goes from one to the other at once,
    /// and that is not a speed.
    pub one: bool,
}

/// Structural part (serial, needs the bus track): starts, stops or
/// restarts voices. Answers `true` if the emitter must have a voice.
pub(crate) fn drive_voice(
    emitter: &AudioEmitter,
    playback: &mut EmitterPlayback,
    position: Vec3,
    clips: &Assets<AudioClip>,
    server: &AssetServer,
    tracks: &mut crate::mixer::MixerTracks,
    listener: ListenerFrame,
    allow_autoplay: bool,
) {
    let request = playback.request.take();
    let slot = playback.voice.get();
    // Clip changed: reload.
    if slot.clip_path != emitter.clip {
        slot.clip_path = emitter.clip.clone();
        slot.clip = (!emitter.clip.is_empty()).then(|| server.load(emitter.clip.clone()));
        slot.autoplayed = false;
        playback.error = None;
    }
    let stale = slot.generation != tracks.generation || slot.structure.as_ref() != Some(&emitter.structure());
    let alive = slot.voice.as_ref().is_some_and(Voice::is_alive);
    let mut want = match request {
        Some(play) => play,
        None => alive && !stale,
    };
    // A voice that was playing and must be redone (bus, clip or mixer changed) restarts.
    if request.is_none() && alive && stale {
        want = true;
    }
    if request == Some(true) {
        slot.pending_play = true;
    }
    if request == Some(false) {
        slot.pending_play = false;
    }
    let ready = slot.clip.as_ref().and_then(|h| clips.get(h));
    if let Some(handle) = &slot.clip
        && let Some(bevy::asset::LoadState::Failed(err)) = server.get_load_state(handle)
    {
        playback.error = Some(err.to_string());
    }
    if emitter.autoplay && allow_autoplay && !slot.autoplayed && ready.is_some() {
        slot.autoplayed = true;
        want = true;
    }
    if slot.pending_play && ready.is_some() {
        want = true;
    }

    let restart = want && (!alive || stale || request == Some(true));
    if !want || restart {
        if let Some(voice) = &mut slot.voice {
            voice.stop();
        }
        slot.voice = None;
        slot.track = None;
    }
    if restart && let Some(clip) = ready {
        slot.pending_play = false;
        let spec = VoiceSpec {
            volume_db: emitter.volume_db,
            rate: f64::from(emitter.pitch.max(0.01)),
            looping: emitter.looping,
            spatial: emitter.spatial.then(|| {
                (position, spatial_builder(emitter.min_distance, emitter.max_distance, emitter.falloff, emitter.panning))
            }),
        };
        match tracks.track_mut(&emitter.bus) {
            Some(bus) => match start_voice(clip, bus, listener.id, spec) {
                Ok((voice, track)) => {
                    slot.voice = Some(voice);
                    slot.track = track;
                    slot.generation = tracks.generation;
                    slot.structure = Some(emitter.structure());
                    slot.applied_volume = emitter.volume_db;
                    slot.applied_rate = f64::from(emitter.pitch.max(0.01));
                    slot.last_position = Some(position);
                    // A marker at the very start counts too.
                    slot.markers_at = -1.0;
                    playback.error = None;
                }
                Err(err) => playback.error = Some(err),
            },
            None => playback.error = Some(format!("no bus {:?}", emitter.bus)),
        }
    }
    playback.playing = slot.voice.as_ref().is_some_and(Voice::is_alive);
}

/// Continuous part (parallel): position, volume, pitch and Doppler of a voice
/// that is already playing.
pub(crate) fn update_voice(emitter: &AudioEmitter, playback: &mut EmitterPlayback, position: Vec3, dt: f32, listener: ListenerFrame) {
    let tween = Tween { duration: Duration::from_secs_f32(dt.clamp(0.0, 0.1)), ..Default::default() };
    let slot = playback.voice.get();
    let Some(voice) = &mut slot.voice else {
        playback.distance = None;
        playback.doppler = 1.0;
        return;
    };
    let velocity = match slot.last_position {
        Some(last) if dt > 0.0 => (position - last) / dt,
        _ => Vec3::ZERO,
    };
    slot.last_position = Some(position);
    let mut doppler = 1.0;
    if let Some(track) = &mut slot.track {
        track.set_position(mint(position), tween);
        playback.distance = Some(position.distance(listener.position));
        if dt > 0.0 && listener.one {
            doppler = doppler_ratio(position, velocity, listener.position, listener.velocity, emitter.doppler);
        }
    } else {
        playback.distance = None;
    }
    if (emitter.volume_db - slot.applied_volume).abs() > 1e-3 {
        voice.set_volume(emitter.volume_db.clamp(-60.0, 24.0), tween);
        slot.applied_volume = emitter.volume_db;
    }
    let rate = f64::from(emitter.pitch.max(0.01) * doppler);
    if (rate - slot.applied_rate).abs() > 1e-4 {
        voice.set_rate(rate, tween);
        slot.applied_rate = rate;
    }
    playback.doppler = doppler;
}

/// A one-shot sound playing.
pub(crate) struct OneShot {
    pub voice: Voice,
    pub _track: Option<SpatialTrackHandle>,
    pub bus: String,
    pub generation: u64,
    /// Started by the editor (preview): `stop_previews` stops it.
    pub preview: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falloff_curves() {
        for falloff in [Falloff::Linear, Falloff::Gentle, Falloff::Steep] {
            assert_eq!(falloff.gain_db(0.5, 1.0, 21.0), 0.0);
            assert_eq!(falloff.gain_db(30.0, 1.0, 21.0), -60.0);
        }
        assert_eq!(Falloff::Linear.gain_db(11.0, 1.0, 21.0), -30.0);
        assert!(Falloff::Gentle.gain_db(11.0, 1.0, 21.0) > -30.0);
        assert!(Falloff::Steep.gain_db(11.0, 1.0, 21.0) < -30.0);
        assert_eq!(Falloff::Constant.gain_db(100.0, 1.0, 21.0), 0.0);
    }

    #[test]
    fn report_markers_has_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(report_markers).initialize(&mut world);
    }

    #[test]
    fn markers_are_passed_once_and_again_at_every_turn() {
        use oxide_protocol::wave::{Cues, Marker};
        let mut clip = AudioClip::from_frames(48_000, vec![kira::Frame::ZERO; 48_000]);
        let markers = [("start", 0.0), ("a", 0.2), ("b", 0.5), ("c", 0.9)].map(|(name, at)| Marker { name: name.into(), at });
        clip.cues = Some(std::sync::Arc::new(Cues { markers: markers.into(), play_loop: Some((0.1, 0.8)), ..Default::default() }));
        let passed = |from, to| markers_passed(&clip, from, to, (0.1, 0.8)).collect::<Vec<_>>();
        assert_eq!(passed(-1.0, 0.0), ["start"]);
        assert_eq!(passed(0.0, 0.2), ["a"]);
        assert!(passed(0.2, 0.4).is_empty());
        // From 0.4 to the end of the region and back to 0.25.
        assert_eq!(passed(0.4, 0.25), ["b", "a"]);
    }

    #[test]
    fn doppler_direction() {
        let approaching = doppler_ratio(Vec3::ZERO, Vec3::X * 30.0, Vec3::X * 10.0, Vec3::ZERO, 1.0);
        let leaving = doppler_ratio(Vec3::ZERO, -Vec3::X * 30.0, Vec3::X * 10.0, Vec3::ZERO, 1.0);
        assert!(approaching > 1.05 && leaving < 0.95, "{approaching} {leaving}");
        assert_eq!(doppler_ratio(Vec3::ZERO, Vec3::X * 30.0, Vec3::X * 10.0, Vec3::ZERO, 0.0), 1.0);
        // Perpendicular motion: no effect.
        assert!((doppler_ratio(Vec3::ZERO, Vec3::Z * 30.0, Vec3::X * 10.0, Vec3::ZERO, 1.0) - 1.0).abs() < 1e-5);
    }
}
