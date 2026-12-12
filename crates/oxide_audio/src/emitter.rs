//! Emitter, listener e colpi singoli.
//!
//! Un [`AudioEmitter`] è un componente della scena (si salva, si modifica
//! nell'inspector): clip del Content, bus, volume, pitch, loop, autoplay e,
//! se spaziale, distanze e curva di attenuazione. Ogni emitter spaziale suona
//! su una traccia spaziale di kira figlia del suo bus: kira fa attenuazione e
//! panning nel thread audio, il gioco aggiorna solo posizioni e doppler.
//!
//! I colpi singoli (passi, spari) si chiedono col messaggio [`PlaySound`]:
//! niente entità, la voce sparisce quando finisce.

use bevy::platform::cell::SyncCell;
use bevy::prelude::*;
use kira::listener::ListenerId;
use kira::sound::static_sound::StaticSoundSettings;
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle, StreamingSoundSettings};
use kira::sound::static_sound::StaticSoundHandle;
use kira::sound::{FromFileError, PlaybackState};
use kira::track::{SpatialTrackBuilder, SpatialTrackHandle, TrackHandle};
use kira::{Decibels, Easing, PlaybackRate, Tween};
use std::io::Cursor;
use std::time::Duration;

use crate::clip::{AudioClip, ClipData};

/// Una sorgente sonora nella scena.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, Debug)]
#[require(Transform, EmitterPlayback)]
pub struct AudioEmitter {
    /// Clip nel Content (`audio/step.ogg`).
    pub clip: String,
    /// Bus del mixer (`Music`, `SFX`, `UI`, `Voice` o uno custom).
    pub bus: String,
    /// Guadagno in decibel.
    pub volume_db: f32,
    /// Velocità di riproduzione (1 = originale, 2 = un'ottava sopra).
    pub pitch: f32,
    pub looping: bool,
    /// Parte da solo quando la clip è pronta (nell'editor solo durante il Play).
    pub autoplay: bool,
    /// Posizionato nel mondo: attenuazione con la distanza, panning, doppler.
    pub spatial: bool,
    /// Fino a questa distanza (m) il volume è pieno.
    pub min_distance: f32,
    /// Da questa distanza (m) in poi è silenzio.
    pub max_distance: f32,
    /// Come cala il volume fra le due distanze.
    pub falloff: Falloff,
    /// Quanto il suono si sposta fra le orecchie secondo la direzione
    /// (0 = mono al centro, 1 = tutto da un lato).
    pub panning: f32,
    /// Intensità dell'effetto doppler (0 = spento, 1 = fisico).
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

    /// I campi che, se cambiano, richiedono di far ripartire la voce.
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

/// Curva del volume fra distanza minima e massima. Kira la applica in
/// decibel: `Linear` cala di un numero fisso di dB al metro.
#[derive(Reflect, Clone, Copy, Debug, PartialEq, Eq, Default, Hash)]
#[reflect(Debug, Default)]
pub enum Falloff {
    #[default]
    Linear,
    /// Resta forte a lungo e cala vicino alla distanza massima.
    Gentle,
    /// Cala subito appena ci si allontana dalla distanza minima.
    Steep,
    /// Nessuna attenuazione (solo panning).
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

    /// Guadagno in dB a una distanza: la stessa formula di kira (per i test,
    /// per l'editor e per lo stato letto via BRP).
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

/// Chi ascolta. Senza, ascolta la camera 3D attiva del gioco (nell'editor,
/// fuori dal Play, la camera dell'editor).
#[derive(Component, Reflect, Clone, Copy, Debug, Default)]
#[reflect(Component, Default)]
pub struct AudioListener;

/// Lo stato di riproduzione di un emitter, aggiunto da solo. Si legge per
/// sapere se suona; si comanda con [`AudioEmitterCommand`] o coi metodi.
#[derive(Component)]
pub struct EmitterPlayback {
    /// Suona adesso.
    pub playing: bool,
    /// La clip non si carica o non si decodifica.
    pub error: Option<String>,
    /// Rapporto di velocità dovuto al doppler.
    pub doppler: f32,
    /// Distanza dal listener all'ultimo aggiornamento.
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
    /// Un Play chiesto prima che la clip fosse pronta.
    pending_play: bool,
    /// Where the voice was when its markers were last looked at.
    markers_at: f64,
}

/// Comando a un emitter.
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

/// Suona una clip una volta (o in loop finché non si ferma il bus): passi,
/// colpi, interfaccia.
#[derive(Message, Clone, Debug)]
pub struct PlaySound {
    pub clip: Handle<AudioClip>,
    pub bus: String,
    /// Con una posizione il suono è spaziale, con le distanze date.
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
    Streaming(StreamingSoundHandle<FromFileError>),
}

impl Voice {
    pub fn state(&self) -> PlaybackState {
        match self {
            Self::Static(h) => h.state(),
            Self::Streaming(h) => h.state(),
        }
    }

    pub fn is_alive(&self) -> bool {
        !matches!(self.state(), PlaybackState::Stopped)
    }

    fn set_volume(&mut self, db: f32, tween: Tween) {
        match self {
            Self::Static(h) => h.set_volume(Decibels(db), tween),
            Self::Streaming(h) => h.set_volume(Decibels(db), tween),
        }
    }

    fn set_rate(&mut self, rate: f64, tween: Tween) {
        match self {
            Self::Static(h) => h.set_playback_rate(PlaybackRate(rate), tween),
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
            Self::Streaming(h) => h.stop(tween),
        }
    }

    /// Playback position in seconds.
    pub fn position(&self) -> f64 {
        match self {
            Self::Static(h) => h.position(),
            Self::Streaming(h) => h.position(),
        }
    }
}

/// Dove e come suonare una voce.
pub(crate) struct VoiceSpec {
    pub volume_db: f32,
    pub rate: f64,
    pub looping: bool,
    pub spatial: Option<(Vec3, SpatialTrackBuilder)>,
}

/// Avvia una voce su un bus. Risponde con la voce e, se spaziale, la sua traccia.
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
        ClipData::Streaming(bytes) => {
            let mut settings = StreamingSoundSettings::new().volume(volume).playback_rate(rate);
            if spec.looping {
                settings = settings.loop_region(clip.looped());
            }
            let data = StreamingSoundData::from_cursor(Cursor::new(bytes.clone())).map_err(|err| err.to_string())?.with_settings(settings);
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

/// Velocità del suono (m/s).
const SPEED_OF_SOUND: f32 = 343.0;

/// Rapporto di velocità del doppler fra una sorgente e un listener che si muovono.
pub fn doppler_ratio(source: Vec3, source_velocity: Vec3, listener: Vec3, listener_velocity: Vec3, strength: f32) -> f32 {
    if strength <= 0.0 {
        return 1.0;
    }
    let to_listener = (listener - source).normalize_or_zero();
    if to_listener == Vec3::ZERO {
        return 1.0;
    }
    // Componenti di avvicinamento: positive se si vengono incontro.
    let source_closing = (source_velocity.dot(to_listener) * strength).clamp(-SPEED_OF_SOUND * 0.5, SPEED_OF_SOUND * 0.5);
    let listener_closing = (-listener_velocity.dot(to_listener) * strength).clamp(-SPEED_OF_SOUND * 0.5, SPEED_OF_SOUND * 0.5);
    ((SPEED_OF_SOUND + listener_closing) / (SPEED_OF_SOUND - source_closing)).clamp(0.5, 2.0)
}

/// Ciò che il sistema degli emitter sa del listener in questo frame.
#[derive(Clone, Copy)]
pub(crate) struct ListenerFrame {
    pub id: ListenerId,
    pub position: Vec3,
    pub velocity: Vec3,
}

/// Parte strutturale (seriale, serve la traccia del bus): avvia, ferma o
/// riavvia le voci. Risponde `true` se l'emitter deve avere una voce.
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
    // Clip cambiata: si ricarica.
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
    // Una voce che suonava e va rifatta (bus, clip o mixer cambiati) riparte.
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

/// Parte continua (parallela): posizione, volume, pitch e doppler di una voce
/// che suona già.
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
        if dt > 0.0 {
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

/// Un colpo singolo in riproduzione.
pub(crate) struct OneShot {
    pub voice: Voice,
    pub _track: Option<SpatialTrackHandle>,
    pub bus: String,
    pub generation: u64,
    /// Avviato dall'editor (anteprima): lo ferma `stop_previews`.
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
        // Moto perpendicolare: nessun effetto.
        assert!((doppler_ratio(Vec3::ZERO, Vec3::Z * 30.0, Vec3::X * 10.0, Vec3::ZERO, 1.0) - 1.0).abs() < 1e-5);
    }
}
