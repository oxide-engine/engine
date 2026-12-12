//! L'audio di Oxide, su [kira](https://docs.rs/kira) (scelta motivata in
//! `docs/audio.md`).
//!
//! - [`AudioEmitter`]: sorgente nella scena (clip del Content, bus, volume,
//!   pitch, loop, autoplay, spaziale con attenuazione, panning e doppler);
//! - [`AudioListener`]: chi ascolta (di default la camera attiva);
//! - [`PlaySound`]: colpi singoli senza entità;
//! - [`AudioMixer`]: bus Master/Music/SFX/UI/Voice più quelli del progetto,
//!   con volume, mute, solo ed effetti (passa-basso, passa-alto, riverbero),
//!   salvati in un file `.oxmixer` del Content;
//! - metodi BRP `oxide.audio.*` per l'editor;
//! - [`AudioAnalysis`]: levels, bands, spectrum, onsets and tempo of every
//!   bus, once a frame (Live module, `docs/live.md`);
//! - [`MusicClock`]: the musical clock of the game (tempo, beats, bars, tap
//!   tempo, MIDI clock);
//! - [`MusicPlayer`]: game-level music on the Music bus (play, crossfade,
//!   queue on the next beat or bar);
//! - [`LineIn`]: the line-in or microphone (cpal) on the "Line In" bus, with
//!   the same analysis as the other buses (settings `a.line_in.*`).
//!
//! Il missaggio, gli effetti e la spazializzazione girano nel thread audio di
//! kira; la decodifica nei thread degli asset (clip brevi) o nel thread di
//! streaming di kira (musica); dal frame del gioco partono solo comandi, con
//! gli aggiornamenti degli emitter in parallelo.

pub mod analysis;
pub mod brp;
pub mod clip;
pub mod clock;
pub mod emitter;
pub mod engine;
pub mod line_in;
pub mod mixer;
pub mod music;
pub mod structure;
#[cfg(test)]
mod tests;

use bevy::platform::cell::SyncCell;
use bevy::prelude::*;
use kira::listener::ListenerHandle;
use kira::Tween;
use oxide_cvar::CvarAppExt;
use oxide_remote::EditorOnly;
use oxide_remote::editor::EditorState;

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

/// Tipi da conservare negli hot-restart (oltre a quelli delle scene).
pub fn persistent_type_paths() -> Vec<&'static str> {
    vec![oxide_protocol::audio::AUDIO_EMITTER, oxide_protocol::audio::AUDIO_LISTENER, LevelMusic::TYPE_PATH]
}

/// Analysis and clock, in `PreUpdate`: everything in `Update` reads this
/// frame's values.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioAnalysisSystems;

/// I sistemi dell'audio, in `PostUpdate` dopo la propagazione dei transform.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct AudioSystems;

#[derive(Default)]
pub struct OxideAudioPlugin {
    /// Niente scheda audio: il backend muto di kira (test, server). Lo
    /// impone anche `OXIDE_AUDIO=silent`.
    pub silent: bool,
}

impl Plugin for OxideAudioPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<AssetPlugin>() {
            app.add_plugins(AssetPlugin::default());
        }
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
            app.add_systems(PostUpdate, draw_selected_emitters.after(AudioSystems));
        }
    }
}

/// Il motore: manager di kira, tracce dei bus, listener, colpi singoli.
#[derive(Resource)]
pub struct AudioEngine {
    pub(crate) inner: SyncCell<EngineInner>,
}

pub(crate) struct EngineInner {
    pub manager: Manager,
    pub tracks: MixerTracks,
    pub listener: Option<ListenerHandle>,
    pub oneshots: Vec<OneShot>,
    /// Colpi chiesti prima che la clip fosse caricata.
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

    /// `true` se suona su una scheda audio (non il backend muto).
    pub fn has_device(&mut self) -> bool {
        self.inner.get().manager.is_device()
    }

    /// Volume generale (sopra Master), per le opzioni del gioco.
    pub fn set_global_volume(&mut self, volume_db: f32) {
        let tween = Tween::default();
        self.inner.get().manager.main_track().set_volume(kira::Decibels(volume_db.clamp(-60.0, 12.0)), tween);
    }
}

/// Il listener di questo frame.
#[derive(Resource, Default, Debug, Clone)]
pub struct ListenerState {
    pub entity: Option<Entity>,
    pub position: Vec3,
    pub velocity: Vec3,
}

/// Nell'editor, fuori dal Play: niente autoplay e niente pausa dei bus.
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
        // Le voci dei colpi singoli erano sulle tracce vecchie.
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
    editor: Option<Res<EditorState>>,
) {
    let editing = edit_mode(&editor);
    // Staccati dalla camera del gioco (F8) si ascolta ancora da lì, anche se è spenta.
    let ejected = editor.as_ref().is_some_and(|editor| editor.playing && editor.ejected);
    let chosen = explicit.iter().next().map(|(entity, transform, camera)| (entity, *transform, camera)).or_else(|| {
        // La camera attiva del gioco con l'ordine più alto; nell'editor fuori
        // dal Play si ascolta dalla camera dell'editor.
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
    Some(ListenerFrame { id: engine.listener.as_ref()?.id(), position: state.position, velocity: state.velocity })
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
    // Finito il Play le entità restano: ciò che suonavano no, e al prossimo
    // Play l'autoplay riparte.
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
            transform.translation(),
            &clips,
            &server,
            &mut inner.tracks,
            frame,
            allow_autoplay,
        );
    }
}

/// Posizioni, volume, pitch e doppler: ogni emitter ha i suoi handle, quindi
/// si aggiornano in parallelo.
fn update_emitters(
    mut engine: ResMut<AudioEngine>,
    mut emitters: Query<(&AudioEmitter, &mut EmitterPlayback, &GlobalTransform)>,
    listener: Res<ListenerState>,
    time: Res<Time<Real>>,
) {
    let Some(frame) = listener_frame(engine.inner.get(), &listener) else { return };
    let dt = time.delta_secs();
    emitters.par_iter_mut().for_each(|(emitter, mut playback, transform)| {
        emitter::update_voice(emitter, &mut playback, transform.translation(), dt, frame);
    });
}

/// Quanto aspettare una clip non ancora caricata prima di rinunciare al colpo.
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

/// Nell'editor: raggi di attenuazione degli emitter selezionati (pieno volume
/// e silenzio), sul layer dei gizmo dell'editor.
fn draw_selected_emitters(
    editor: Option<Res<EditorState>>,
    emitters: Query<(&AudioEmitter, &GlobalTransform, &EmitterPlayback)>,
    // Opzionale: il gruppo di gizmo esiste solo se il gioco ha i plugin
    // dell'editor (fuori dall'editor, es. negli esempi, mancherebbe e Bevy
    // farebbe panic sulla validazione del parametro).
    gizmos: Option<Gizmos<oxide_remote::editor::EditorGizmos>>,
) {
    let (Some(editor), Some(mut gizmos)) = (editor, gizmos) else { return };
    if editor.playing {
        return;
    }
    for entity in &editor.selection {
        let Ok((emitter, transform, playback)) = emitters.get(*entity) else { continue };
        if !emitter.spatial {
            continue;
        }
        let center = transform.translation();
        let color = if playback.playing { Color::srgb(0.35, 0.85, 1.0) } else { Color::srgb(0.25, 0.6, 0.9) };
        gizmos.sphere(Isometry3d::from_translation(center), emitter.min_distance.max(0.01), color);
        gizmos.sphere(Isometry3d::from_translation(center), emitter.max_distance.max(0.02), color.with_alpha(0.45));
    }
}

#[cfg(test)]
mod axes_tests {
    use super::*;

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
