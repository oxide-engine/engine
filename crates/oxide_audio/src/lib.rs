//! Oxide's audio, on [kira](https://docs.rs/kira) (choice explained in
//! `docs/audio.md`).
//!
//! - [`AudioEmitter`]: source in the scene (Content clip, bus, volume,
//!   pitch, loop, autoplay, spatial with attenuation, panning and Doppler);
//! - [`AudioListener`]: who listens (by default the active camera);
//! - [`PlaySound`]: one-shot sounds without an entity;
//! - [`AudioMixer`]: Master/Music/SFX/UI/Voice buses plus the project's own,
//!   with volume, mute, solo and effects (low-pass, high-pass, reverb),
//!   saved in a `.oxmixer` file of the Content;
//! - `oxide.audio.*` BRP methods for the editor;
//! - [`AudioAnalysis`]: levels, bands, spectrum, onsets and tempo of every
//!   bus, once a frame (Live module, `docs/live.md`);
//! - [`MusicClock`]: the musical clock of the game (tempo, beats, bars, tap
//!   tempo, MIDI clock);
//! - [`MusicPlayer`]: game-level music on the Music bus (play, crossfade,
//!   queue on the next beat or bar);
//! - [`LineIn`]: the line-in or microphone (cpal) on the "Line In" bus, with
//!   the same analysis as the other buses (settings `a.line_in.*`).
//!
//! Mixing, effects and spatialisation run in kira's audio thread;
//! decoding in the asset threads (short clips) or in kira's streaming
//! thread (music); from the game frame only commands are sent, with
//! emitter updates in parallel.

pub mod analysis;
pub mod brp;
pub mod clip;
pub mod clock;
pub mod emitter;
pub mod engine;
pub mod line_in;
pub mod mixer;
pub mod music;
mod radii;
pub mod structure;
pub mod weather_clips;
#[cfg(test)]
mod tests;

use bevy::platform::cell::SyncCell;
use bevy::prelude::*;
use kira::listener::ListenerHandle;
use kira::Tween;
use oxide_cvar::CvarAppExt;
use oxide_remote::EditorOnly;
use oxide_remote::editor::{EditorState, PartOfWindow};

pub use analysis::{AudioAnalysis, Band};
pub use brp::register_methods;
pub use clock::MusicClock;
pub use line_in::{LINE_IN_BUS, LineIn, LineInSettings};
pub use music::{LevelMusic, MusicPlayer};
pub use structure::{MusicStructure, TrackAnalysisAsset};
pub use clip::{AudioClip, AudioClipLoader};
pub use emitter::{AudioEmitter, AudioEmitterCommand, AudioListener, AudioMarker, EmitterPlayback, Falloff, PlaySound};
pub use mixer::{AudioContent, AudioMixer, MixerAsset};
pub use oxide_protocol::audio::{BusConfig, BusEffect, MixerConfig};

use emitter::{ListenerFrame, OneShot};
use engine::Manager;
use mixer::MixerTracks;

pub mod prelude {
    pub use crate::{
        AudioAnalysis, AudioClip, AudioEmitter, AudioEmitterCommand, AudioListener, AudioMixer, Band, EmitterPlayback, Falloff, MusicClock,
        LevelMusic, MusicPlayer, MusicStructure, PlaySound,
    };
}

/// Types to keep across hot-restarts (besides those of scenes).
pub fn persistent_type_paths() -> Vec<&'static str> {
    vec![oxide_protocol::audio::AUDIO_EMITTER, oxide_protocol::audio::AUDIO_LISTENER, LevelMusic::TYPE_PATH]
}

/// Analysis and clock, in `PreUpdate`: everything in `Update` reads this
/// frame's values.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioAnalysisSystems;

/// The audio systems, in `PostUpdate` after transform propagation.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioSystems;

#[derive(Default)]
pub struct OxideAudioPlugin {
    /// No sound card: kira's silent backend (tests, servers).
    /// `OXIDE_AUDIO=silent` also forces it.
    pub silent: bool,
}

impl Plugin for OxideAudioPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<AssetPlugin>() {
            app.add_plugins(AssetPlugin::default());
        }
        weather_clips::build(app);
        app.init_asset::<AudioClip>()
            .init_asset_loader::<AudioClipLoader>()
            .init_asset::<MixerAsset>()
            .init_asset_loader::<mixer::MixerLoader>()
            .init_asset::<TrackAnalysisAsset>()
            .init_asset_loader::<structure::TrackAnalysisLoader>()
            .register_type::<AudioEmitter>()
            .register_type::<LevelMusic>()
            .register_type::<AudioListener>()
            .register_type::<Falloff>()
            .init_resource::<AudioMixer>()
            .init_resource::<ListenerState>()
            .init_resource::<AudioAnalysis>()
            .init_resource::<MusicClock>()
            .init_resource::<MusicPlayer>()
            .init_resource::<MusicStructure>()
            .init_resource::<LineIn>()
            .register_cvars::<LineInSettings>("a.line_in")
            .add_message::<AudioEmitterCommand>()
            .add_message::<AudioMarker>()
            .add_message::<PlaySound>()
            .insert_resource(AudioEngine::new(if self.silent { Manager::silent() } else { Manager::new() }))
            .configure_sets(PostUpdate, AudioSystems.after(TransformSystems::Propagate))
            .add_systems(Startup, mixer::load_mixer_file)
            .add_systems(PreUpdate, (analysis::update_analysis, clock::advance_clock, structure::update_structure).chain().in_set(AudioAnalysisSystems))
            .add_systems(Update, music::play_level_music)
            .add_systems(
                PostUpdate,
                (
                    mixer::apply_mixer_file,
                    line_in::apply_line_in,
                    sync_mixer,
                    update_listener,
                    drive_emitters,
                    update_emitters,
                    emitter::report_markers,
                    play_sounds,
                    music::drive_music,
                )
                    .chain()
                    .in_set(AudioSystems),
            );
        if app.is_plugin_added::<bevy::gizmos::GizmoPlugin>() {
            app.add_plugins(radii::plugin);
        }
    }
}

/// The engine: kira manager, bus tracks, listener, one-shot sounds.
#[derive(Resource)]
pub struct AudioEngine {
    pub(crate) inner: SyncCell<EngineInner>,
}

pub(crate) struct EngineInner {
    pub manager: Manager,
    pub tracks: MixerTracks,
    pub listener: Option<ListenerHandle>,
    pub oneshots: Vec<OneShot>,
    /// Sounds requested before the clip was loaded.
    pub pending: Vec<(PlaySound, bool, f32)>,
    pub paused: bool,
    pub next_preview: u64,
}

impl AudioEngine {
    pub(crate) fn new(mut manager: Manager) -> Self {
        let listener = match manager.add_listener() {
            Ok(listener) => Some(listener),
            Err(err) => {
                error!("audio listener not created: {err}");
                None
            }
        };
        Self {
            inner: SyncCell::new(EngineInner {
                manager,
                tracks: MixerTracks::default(),
                listener,
                oneshots: Vec::new(),
                pending: Vec::new(),
                paused: false,
                next_preview: 0,
            }),
        }
    }

    /// `true` if it plays on a sound card (not the silent backend).
    pub fn has_device(&mut self) -> bool {
        self.inner.get().manager.is_device()
    }

    /// Master volume (above Master), for the game's options.
    pub fn set_global_volume(&mut self, volume_db: f32) {
        let tween = Tween::default();
        self.inner.get().manager.main_track().set_volume(kira::Decibels(volume_db.clamp(-60.0, 12.0)), tween);
    }
}

/// This frame's listener.
#[derive(Resource, Default, Debug, Clone)]
pub struct ListenerState {
    pub entity: Option<Entity>,
    pub position: Vec3,
    pub velocity: Vec3,
    /// How it is turned, as a camera.
    rotation: Quat,
    /// The other players at this machine, when the window is divided: where they are, and
    /// how they are turned.
    others: Vec<(Vec3, Quat)>,
}

impl ListenerState {
    /// Where a sound has to play for this listener. In a divided window it is heard by the
    /// player nearest to it, from the side it has for them: a door that opens beside the
    /// second player is not silent because the first one is far away.
    fn heard_at(&self, sound: Vec3) -> Vec3 {
        let nearest = self.others.iter().min_by(|a, b| a.0.distance_squared(sound).total_cmp(&b.0.distance_squared(sound)));
        match nearest {
            Some((ears, turned)) if ears.distance_squared(sound) < self.position.distance_squared(sound) => {
                self.position + self.rotation * (turned.inverse() * (sound - *ears))
            }
            _ => sound,
        }
    }
}

/// In the editor, outside Play: no autoplay and no bus pause.
fn edit_mode(editor: &Option<Res<EditorState>>) -> bool {
    editor.as_ref().is_some_and(|state| !state.playing)
}

fn sync_mixer(
    mut engine: ResMut<AudioEngine>,
    mixer: Res<AudioMixer>,
    time: Res<Time<Real>>,
    virtual_time: Res<Time<Virtual>>,
    editor: Option<Res<EditorState>>,
    line_in: Res<LineIn>,
    line_in_settings: Res<LineInSettings>,
) {
    let inner = engine.inner.get();
    inner.manager.advance(time.delta_secs());
    let paused = virtual_time.is_paused() && !edit_mode(&editor);
    inner.paused = paused;
    if inner.tracks.sync(&mut inner.manager, &mixer.config, &mixer.user_volumes, paused) {
        // The voices of the one-shot sounds were on the old tracks.
        inner.oneshots.clear();
    }
    let shared = line_in.existing().filter(|_| line_in_settings.enabled);
    inner.tracks.sync_line_in(&mut inner.manager, shared, line_in_settings.monitoring() && !line_in.active_is_loopback());
}

fn update_listener(
    mut engine: ResMut<AudioEngine>,
    mut state: ResMut<ListenerState>,
    time: Res<Time<Real>>,
    explicit: Query<(Entity, &GlobalTransform, Has<Camera3d>), With<AudioListener>>,
    cameras: Query<(Entity, &Camera, &GlobalTransform, Has<EditorOnly>), With<Camera3d>>,
    parts: Query<(Entity, &Camera, &GlobalTransform), With<PartOfWindow>>,
    editor: Option<Res<EditorState>>,
) {
    let editing = edit_mode(&editor);
    // Detached from the game camera (F8) you still listen from there, even if it is off.
    let ejected = editor.as_ref().is_some_and(|editor| editor.playing && editor.ejected);
    let chosen = explicit.iter().next().map(|(entity, transform, camera)| (entity, *transform, camera)).or_else(|| {
        // The game's active camera with the highest order; in the editor outside
        // Play you listen from the editor camera.
        let mut candidates: Vec<_> = cameras
            .iter()
            .filter(|(_, camera, _, editor_only)| (camera.is_active || ejected) && *editor_only == editing)
            .collect();
        candidates.sort_by_key(|(_, camera, _, _)| std::cmp::Reverse(camera.order));
        candidates
            .first()
            .map(|(entity, _, transform, _)| (*entity, **transform, true))
            .or_else(|| cameras.iter().find(|(_, camera, _, _)| camera.is_active).map(|(e, _, t, _)| (e, *t, true)))
    });
    let Some((entity, transform, camera)) = chosen else { return };
    let position = transform.translation();
    let dt = time.delta_secs();
    state.velocity = if state.entity == Some(entity) && dt > 0.0 { (position - state.position) / dt } else { Vec3::ZERO };
    state.entity = Some(entity);
    state.position = position;
    state.rotation = if camera { transform.rotation() } else { transform.rotation() * oxide_axes::LOOK_FORWARD };
    state.others.clear();
    state.others.extend(parts.iter().filter(|(other, camera, _)| *other != entity && camera.is_active).map(|(_, _, place)| (place.translation(), place.rotation())));
    if let Some(listener) = &mut engine.inner.get().listener {
        let tween = Tween { duration: std::time::Duration::from_secs_f32(dt.clamp(0.0, 0.1)), ..Default::default() };
        listener.set_position(emitter::mint(position), tween);
        let rotation = ears(transform.rotation(), camera);
        listener.set_orientation(mint::Quaternion { v: mint::Vector3 { x: rotation.x, y: rotation.y, z: rotation.z }, s: rotation.w }, tween);
    }
}

/// The orientation of the listener in kira's space (right ear along +X, see
/// `emitter::mint`). A camera looks along its -Z, any other entity along its +X.
fn ears(rotation: Quat, camera: bool) -> Quat {
    let look = if camera { rotation } else { rotation * oxide_axes::LOOK_FORWARD };
    oxide_axes::y_up::rotation_back(look * oxide_axes::y_up::LOOK.inverse())
}

fn listener_frame(engine: &mut EngineInner, state: &ListenerState) -> Option<ListenerFrame> {
    Some(ListenerFrame { id: engine.listener.as_ref()?.id(), position: state.position, velocity: state.velocity, one: state.others.is_empty() })
}

fn drive_emitters(
    mut engine: ResMut<AudioEngine>,
    mut commands: MessageReader<AudioEmitterCommand>,
    mut emitters: Query<(&AudioEmitter, &mut EmitterPlayback, &GlobalTransform)>,
    clips: Res<Assets<AudioClip>>,
    server: Res<AssetServer>,
    listener: Res<ListenerState>,
    editor: Option<Res<EditorState>>,
    mut was_playing: Local<bool>,
) {
    let inner = engine.inner.get();
    // After Play ends the entities stay: what they were playing does not, and at the next
    // Play autoplay restarts.
    let playing = editor.as_ref().is_some_and(|editor| editor.playing);
    if std::mem::replace(&mut *was_playing, playing) && !playing {
        for (_, mut playback, _) in &mut emitters {
            playback.stop();
            playback.voice.get().autoplayed = false;
        }
        for shot in &mut inner.oneshots {
            shot.voice.stop();
        }
    }
    for command in commands.read() {
        if let Ok((_, mut playback, _)) = emitters.get_mut(command.entity) {
            playback.request = Some(command.play);
        }
    }
    let Some(frame) = listener_frame(inner, &listener) else { return };
    let allow_autoplay = !edit_mode(&editor);
    for (emitter, mut playback, transform) in &mut emitters {
        emitter::drive_voice(
            emitter,
            &mut playback,
            listener.heard_at(transform.translation()),
            &clips,
            &server,
            &mut inner.tracks,
            frame,
            allow_autoplay,
        );
    }
}

/// Positions, volume, pitch and Doppler: each emitter has its own handles, so
/// they are updated in parallel.
fn update_emitters(
    mut engine: ResMut<AudioEngine>,
    mut emitters: Query<(&AudioEmitter, &mut EmitterPlayback, &GlobalTransform)>,
    listener: Res<ListenerState>,
    time: Res<Time<Real>>,
) {
    let Some(frame) = listener_frame(engine.inner.get(), &listener) else { return };
    let dt = time.delta_secs();
    emitters.par_iter_mut().for_each(|(emitter, mut playback, transform)| {
        emitter::update_voice(emitter, &mut playback, listener.heard_at(transform.translation()), dt, frame);
    });
}

/// How long to wait for a clip not yet loaded before giving up on the one-shot sound.
const PENDING_TIMEOUT_SECS: f32 = 5.0;

fn play_sounds(
    mut engine: ResMut<AudioEngine>,
    mut requests: MessageReader<PlaySound>,
    clips: Res<Assets<AudioClip>>,
    listener: Res<ListenerState>,
    time: Res<Time<Real>>,
) {
    let inner = engine.inner.get();
    inner.pending.extend(requests.read().map(|request| (request.clone(), false, 0.0)));
    let Some(frame) = listener_frame(inner, &listener) else { return };
    let pending = std::mem::take(&mut inner.pending);
    for (request, preview, waited) in pending {
        let Some(clip) = clips.get(&request.clip) else {
            if waited < PENDING_TIMEOUT_SECS {
                inner.pending.push((request, preview, waited + time.delta_secs()));
            }
            continue;
        };
        let request = PlaySound { position: request.position.map(|at| listener.heard_at(at)), ..request };
        start_oneshot(inner, clip, &request, preview, frame);
    }
    inner.oneshots.retain(|shot| shot.voice.is_alive() && shot.generation == inner.tracks.generation);
}

pub(crate) fn start_oneshot(inner: &mut EngineInner, clip: &AudioClip, request: &PlaySound, preview: bool, frame: ListenerFrame) {
    let spec = emitter::VoiceSpec {
        volume_db: request.volume_db,
        rate: f64::from(request.pitch.max(0.01)),
        looping: request.looping,
        spatial: request.position.map(|p| (p, emitter::spatial_builder(request.min_distance, request.max_distance, Falloff::Linear, 0.75))),
    };
    let generation = inner.tracks.generation;
    let Some(bus) = inner.tracks.track_mut(&request.bus) else { return };
    match emitter::start_voice(clip, bus, frame.id, spec) {
        Ok((voice, track)) => inner.oneshots.push(OneShot { voice, _track: track, bus: request.bus.clone(), generation, preview }),
        Err(err) => warn!("sound not played: {err}"),
    }
}

#[cfg(test)]
mod axes_tests {
    use super::*;

    /// What is beside the second player sounds as near, and on the same side, as it is for them.
    #[test]
    fn a_sound_is_heard_by_the_nearest_player() {
        let look = |yaw: f32| oxide_axes::look_angles(yaw, 0.0);
        let alone = ListenerState { rotation: look(0.4), ..default() };
        let sound = Vec3::new(103.0, 1.0, 0.0);
        assert_eq!(alone.heard_at(sound), sound);
        let there = Vec3::new(100.0, 0.0, 0.0);
        let two = ListenerState { others: vec![(there, look(2.0))], ..alone };
        let heard = two.heard_at(sound);
        assert!((heard.length() - sound.distance(there)).abs() < 1e-4, "{heard}");
        let for_them = look(2.0).inverse() * (sound - there);
        assert!((two.rotation.inverse() * heard).abs_diff_eq(for_them, 1e-4), "the same side");
        let near = Vec3::new(1.0, 2.0, 0.0);
        assert_eq!(two.heard_at(near), near, "what is near the first player stays where it is");
    }

    /// What is on the right of the listener reaches the right ear.
    #[test]
    fn right_is_right() {
        for yaw in [0.0f32, 0.7, -2.0] {
            for (rotation, camera) in [(oxide_axes::look_angles(yaw, 0.3), true), (Quat::from_rotation_z(yaw), false)] {
                let right = oxide_axes::y_up::point_back(Quat::from_rotation_z(yaw) * oxide_axes::RIGHT);
                assert!((ears(rotation, camera) * Vec3::X).abs_diff_eq(right, 1e-5), "{yaw} {camera}");
            }
        }
    }
}
