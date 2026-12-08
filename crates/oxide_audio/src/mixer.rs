//! Bus e mixer.
//!
//! Ogni bus è una sotto-traccia di kira sotto quella del suo genitore; Master
//! sta sotto la traccia principale. In fondo agli effetti di ogni bus ci sono
//! il fader (volume e mute, come effetto di kira) e il misuratore: il VU è
//! quindi dopo il fader, come in un mixer vero.
//!
//! Volume, mute, solo ed effetti già presenti cambiano al volo. Se cambia la
//! forma del mixer (bus aggiunti o tolti, genitori, tipo o numero di effetti)
//! le tracce si ricostruiscono e gli emitter che suonavano ripartono.
//!
//! La configurazione sta in un file `.oxmixer` (RON) nel Content: si carica
//! come asset, quindi si ricarica a caldo quando l'editor la reimporta.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::prelude::*;
use kira::effect::filter::{FilterBuilder, FilterHandle, FilterMode};
use kira::effect::reverb::{ReverbBuilder, ReverbHandle};
use kira::effect::volume_control::{VolumeControlBuilder, VolumeControlHandle};
use kira::track::{TrackBuilder, TrackHandle};
use kira::{Decibels, Mix, Tween};
use oxide_protocol::audio::{BusConfig, BusEffect, MixerConfig};

use crate::analysis::{AnalyzerBuilder, AnalyzerTap};
use crate::engine::{Manager, Meter, MeterBuilder};
use crate::line_in::{LINE_IN_BUS, LineInShared, LineInSound};

/// Il mixer del gioco: configurazione corrente e da dove viene.
#[derive(Resource, Debug, Clone)]
pub struct AudioMixer {
    pub config: MixerConfig,
    /// Percorso nel Content del file del mixer.
    pub path: String,
    /// Modifiche fatte dal vivo (editor, gioco) non ancora salvate.
    pub dirty: bool,
    /// Volumi del giocatore (impostazioni del gioco), lineari da 0 a 1, per
    /// nome del bus. Si moltiplicano al volume del bus senza cambiarlo: non
    /// finiscono nel `.oxmixer` e non lo rendono da salvare.
    pub user_volumes: HashMap<String, f32>,
    pub(crate) handle: Option<Handle<MixerAsset>>,
}

impl Default for AudioMixer {
    fn default() -> Self {
        Self {
            config: MixerConfig::default(),
            path: oxide_protocol::audio::DEFAULT_MIXER.to_owned(),
            dirty: false,
            user_volumes: HashMap::new(),
            handle: None,
        }
    }
}

impl AudioMixer {
    /// Modifica la configurazione dal codice (o dall'editor): la si applica al
    /// frame dopo e il mixer risulta da salvare.
    pub fn edit(&mut self, change: impl FnOnce(&mut MixerConfig)) {
        change(&mut self.config);
        self.config.normalize();
        self.dirty = true;
    }

    pub fn set_volume(&mut self, bus: &str, volume_db: f32) {
        self.edit(|config| {
            if let Some(bus) = config.bus_mut(bus) {
                bus.volume_db = volume_db.clamp(-60.0, 12.0);
            }
        });
    }

    pub fn set_muted(&mut self, bus: &str, muted: bool) {
        self.edit(|config| {
            if let Some(bus) = config.bus_mut(bus) {
                bus.muted = muted;
            }
        });
    }
}

/// Dove sta il Content del progetto in sviluppo (per salvare il mixer) e
/// quali file contiene. Lo riempie `oxide_runtime`; senza progetto (test,
/// gioco distribuito) il mixer non si salva e si usa quello predefinito.
#[derive(Resource, Clone, Default)]
pub struct AudioContent {
    pub content_dir: Option<PathBuf>,
    /// `true` se il percorso logico esiste fra gli asset del progetto.
    pub exists: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
}

impl AudioContent {
    fn has(&self, logical: &str) -> bool {
        self.exists.as_ref().is_some_and(|exists| exists(logical))
    }
}

/// Il file `.oxmixer` caricato.
#[derive(Asset, TypePath, Debug, Clone)]
pub struct MixerAsset(pub MixerConfig);

#[derive(Default, TypePath)]
pub struct MixerLoader;

impl AssetLoader for MixerLoader {
    type Asset = MixerAsset;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(&self, reader: &mut dyn Reader, _: &(), _: &mut LoadContext<'_>) -> Result<MixerAsset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let text = std::str::from_utf8(&bytes).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        from_ron(text).map(MixerAsset).map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))
    }

    fn extensions(&self) -> &[&str] {
        &[oxide_protocol::audio::MIXER_EXTENSION]
    }
}

/// Legge un file `.oxmixer` (e lo normalizza: Master in testa, bus
/// predefiniti presenti, genitori validi).
pub fn from_ron(text: &str) -> Result<MixerConfig, String> {
    let mut config: MixerConfig = ron::from_str(text).map_err(|err| err.to_string())?;
    config.normalize();
    Ok(config)
}

/// Testo RON del mixer, come lo scrive l'editor.
pub fn to_ron(config: &MixerConfig) -> String {
    let pretty = ron::ser::PrettyConfig::new().depth_limit(4).struct_names(true);
    ron::ser::to_string_pretty(config, pretty).unwrap_or_default()
}

enum EffectHandle {
    Filter(FilterHandle),
    Reverb(ReverbHandle),
}

pub(crate) struct BusTrack {
    pub name: String,
    pub track: TrackHandle,
    pub meter: Arc<Meter>,
    /// Pre-fader copy of the signal for the analysis.
    pub tap: Arc<AnalyzerTap>,
    fader: VolumeControlHandle,
    effects: Vec<EffectHandle>,
    applied: Option<BusConfig>,
    applied_silenced: bool,
    applied_user: f32,
    paused: bool,
}

/// The Line In bus: not part of the `.oxmixer`, a child of Master while the
/// line-in is on. Its fader is the monitor.
pub(crate) struct LineInTrack {
    /// Kept alive: dropping it removes the bus.
    _track: TrackHandle,
    tap: Arc<AnalyzerTap>,
    meter: Arc<Meter>,
    fader: VolumeControlHandle,
    monitor: bool,
    /// The generation of the bus tracks it hangs under.
    generation: u64,
    shared: Arc<LineInShared>,
}

/// Le tracce di kira dei bus, nello stesso ordine della configurazione.
#[derive(Default)]
pub(crate) struct MixerTracks {
    pub buses: Vec<BusTrack>,
    pub line_in: Option<LineInTrack>,
    /// Firma della forma del mixer con cui sono state costruite le tracce.
    shape: Vec<(String, Option<String>, Vec<&'static str>)>,
    /// Cresce a ogni ricostruzione: le voci delle generazioni vecchie sono morte.
    pub generation: u64,
}

fn shape_of(config: &MixerConfig) -> Vec<(String, Option<String>, Vec<&'static str>)> {
    config.buses.iter().map(|b| (b.name.clone(), b.parent.clone(), b.effects.iter().map(BusEffect::kind).collect())).collect()
}

const TWEEN_SECS: f32 = 0.05;

fn monitor_db(monitor: bool) -> f32 {
    if monitor { 0.0 } else { Decibels::SILENCE.0 }
}

fn tween() -> Tween {
    Tween { duration: std::time::Duration::from_secs_f32(TWEEN_SECS), ..Default::default() }
}

fn fader_db(bus: &BusConfig, silenced: bool, user: f32) -> f32 {
    if bus.muted || silenced || user <= 0.001 {
        Decibels::SILENCE.0
    } else {
        // Il volume del giocatore (lineare) si somma in decibel.
        (bus.volume_db + 20.0 * user.min(1.0).log10()).clamp(-60.0, 12.0)
    }
}

impl MixerTracks {
    pub fn index(&self, name: &str) -> Option<usize> {
        self.buses.iter().position(|b| b.name == name)
    }

    pub fn track_mut(&mut self, name: &str) -> Option<&mut TrackHandle> {
        let index = self.index(name).or_else(|| self.index("Master"))?;
        Some(&mut self.buses[index].track)
    }

    /// Porta le tracce alla configurazione. `true` se sono state ricostruite.
    pub fn sync(&mut self, manager: &mut Manager, config: &MixerConfig, user: &HashMap<String, f32>, game_paused: bool) -> bool {
        let shape = shape_of(config);
        let rebuilt = shape != self.shape || self.buses.is_empty();
        if rebuilt {
            self.rebuild(manager, config);
            self.shape = shape;
        }
        let silenced = config.silenced_by_solo();
        for (bus, track) in config.buses.iter().zip(self.buses.iter_mut()) {
            let silent = silenced.contains(&bus.name);
            let gain = user.get(&bus.name).copied().unwrap_or(1.0);
            if track.applied.as_ref() != Some(bus) || track.applied_silenced != silent || track.applied_user != gain {
                track.fader.set_volume(fader_db(bus, silent, gain), tween());
                for (effect, handle) in bus.effects.iter().zip(track.effects.iter_mut()) {
                    apply_effect(effect, handle);
                }
                track.applied = Some(bus.clone());
                track.applied_silenced = silent;
                track.applied_user = gain;
            }
            let pause = bus.pause_with_game && game_paused;
            if pause != track.paused {
                if pause {
                    track.track.pause(tween());
                } else {
                    track.track.resume(tween());
                }
                track.paused = pause;
            }
        }
        rebuilt
    }

    fn rebuild(&mut self, manager: &mut Manager, config: &MixerConfig) {
        // Le tracce vecchie (e con loro le voci) spariscono con i loro handle.
        self.buses.clear();
        self.generation += 1;
        for bus in &config.buses {
            let mut builder = TrackBuilder::new().sub_track_capacity(512).sound_capacity(256);
            let effects = bus.effects.iter().map(|effect| add_effect(&mut builder, effect)).collect();
            // The analysis is pre-fader: visuals keep reacting when the bus is muted.
            let tap = Arc::new(AnalyzerTap::default());
            builder.add_effect(AnalyzerBuilder(tap.clone()));
            let fader = builder.add_effect(VolumeControlBuilder::new(Decibels(fader_db(bus, false, 1.0))));
            let meter = Arc::new(Meter::default());
            builder.add_effect(MeterBuilder(meter.clone()));
            let parent = bus.parent.as_deref().and_then(|p| self.index(p));
            let track = match parent {
                Some(parent) => self.buses[parent].track.add_sub_track(builder),
                None => manager.add_sub_track(builder),
            };
            match track {
                Ok(track) => self.buses.push(BusTrack {
                    name: bus.name.clone(),
                    track,
                    meter,
                    tap,
                    fader,
                    effects,
                    applied: None,
                    applied_silenced: false,
                    applied_user: 1.0,
                    paused: false,
                }),
                Err(err) => {
                    error!("audio bus {:?} not created: {err}", bus.name);
                    // Le posizioni devono restare allineate alla configurazione.
                    self.shape.clear();
                    return;
                }
            }
        }
    }

    pub fn taps(&self) -> Vec<(String, Arc<AnalyzerTap>)> {
        let mut taps: Vec<_> = self.buses.iter().map(|b| (b.name.clone(), b.tap.clone())).collect();
        if let Some(line_in) = &self.line_in {
            taps.push((LINE_IN_BUS.to_owned(), line_in.tap.clone()));
        }
        taps
    }

    pub fn meters(&self) -> HashMap<String, Arc<Meter>> {
        let mut meters: HashMap<_, _> = self.buses.iter().map(|b| (b.name.clone(), b.meter.clone())).collect();
        if let Some(line_in) = &self.line_in {
            meters.insert(LINE_IN_BUS.to_owned(), line_in.meter.clone());
        }
        meters
    }

    /// Builds, keeps or removes the Line In bus. `shared` is `None` when the
    /// line-in is off; `monitor` opens its fader.
    pub fn sync_line_in(&mut self, manager: &mut Manager, shared: Option<&Arc<LineInShared>>, monitor: bool) {
        let Some(shared) = shared else {
            self.line_in = None;
            return;
        };
        let stale = self.line_in.as_ref().is_none_or(|track| track.generation != self.generation || !Arc::ptr_eq(&track.shared, shared));
        if stale {
            self.line_in = None;
            let mut builder = TrackBuilder::new().sound_capacity(4);
            let tap = Arc::new(AnalyzerTap::default());
            builder.add_effect(AnalyzerBuilder(tap.clone()));
            let fader = builder.add_effect(VolumeControlBuilder::new(Decibels(monitor_db(monitor))));
            let meter = Arc::new(Meter::default());
            builder.add_effect(MeterBuilder(meter.clone()));
            let track = match self.index("Master") {
                Some(master) => self.buses[master].track.add_sub_track(builder),
                None => manager.add_sub_track(builder),
            };
            let mut track = match track {
                Ok(track) => track,
                Err(err) => {
                    error!("Line In bus not created: {err}");
                    return;
                }
            };
            if let Err(err) = track.play(LineInSound::new(shared.clone())) {
                error!("line-in not played: {err:?}");
                return;
            }
            self.line_in = Some(LineInTrack { _track: track, tap, meter, fader, monitor, generation: self.generation, shared: shared.clone() });
        }
        if let Some(line_in) = &mut self.line_in
            && line_in.monitor != monitor
        {
            line_in.fader.set_volume(monitor_db(monitor), tween());
            line_in.monitor = monitor;
        }
    }
}

fn add_effect(builder: &mut TrackBuilder, effect: &BusEffect) -> EffectHandle {
    match *effect {
        BusEffect::LowPass { cutoff_hz, resonance, mix } | BusEffect::HighPass { cutoff_hz, resonance, mix } => {
            let mode = if matches!(effect, BusEffect::LowPass { .. }) { FilterMode::LowPass } else { FilterMode::HighPass };
            EffectHandle::Filter(builder.add_effect(
                FilterBuilder::new()
                    .mode(mode)
                    .cutoff(f64::from(cutoff_hz.clamp(20.0, 20_000.0)))
                    .resonance(f64::from(resonance.clamp(0.0, 1.0)))
                    .mix(Mix(mix.clamp(0.0, 1.0))),
            ))
        }
        BusEffect::Reverb { feedback, damping, stereo_width, mix } => EffectHandle::Reverb(builder.add_effect(
            ReverbBuilder::new()
                .feedback(f64::from(feedback.clamp(0.0, 0.99)))
                .damping(f64::from(damping.clamp(0.0, 1.0)))
                .stereo_width(f64::from(stereo_width.clamp(0.0, 1.0)))
                .mix(Mix(mix.clamp(0.0, 1.0))),
        )),
    }
}

fn apply_effect(effect: &BusEffect, handle: &mut EffectHandle) {
    match (*effect, handle) {
        (BusEffect::LowPass { cutoff_hz, resonance, mix } | BusEffect::HighPass { cutoff_hz, resonance, mix }, EffectHandle::Filter(h)) => {
            h.set_cutoff(f64::from(cutoff_hz.clamp(20.0, 20_000.0)), tween());
            h.set_resonance(f64::from(resonance.clamp(0.0, 1.0)), tween());
            h.set_mix(Mix(mix.clamp(0.0, 1.0)), tween());
        }
        (BusEffect::Reverb { feedback, damping, stereo_width, mix }, EffectHandle::Reverb(h)) => {
            h.set_feedback(f64::from(feedback.clamp(0.0, 0.99)), tween());
            h.set_damping(f64::from(damping.clamp(0.0, 1.0)), tween());
            h.set_stereo_width(f64::from(stereo_width.clamp(0.0, 1.0)), tween());
            h.set_mix(Mix(mix.clamp(0.0, 1.0)), tween());
        }
        // Tipo diverso: la forma è cambiata e le tracce sono già state ricostruite.
        _ => {}
    }
}

/// Carica il file del mixer all'avvio, se il progetto ce l'ha.
pub(crate) fn load_mixer_file(mut mixer: ResMut<AudioMixer>, content: Option<Res<AudioContent>>, server: Res<AssetServer>) {
    let Some(content) = content else { return };
    if mixer.handle.is_none() && content.has(&mixer.path) {
        mixer.handle = Some(server.load(mixer.path.clone()));
    }
}

/// Il file del mixer caricato o ricaricato (reimport dall'editor) prende il
/// posto della configurazione corrente.
pub(crate) fn apply_mixer_file(
    mut events: MessageReader<AssetEvent<MixerAsset>>,
    assets: Res<Assets<MixerAsset>>,
    mut mixer: ResMut<AudioMixer>,
) {
    let Some(handle) = mixer.handle.clone() else {
        events.clear();
        return;
    };
    for event in events.read() {
        if event.is_loaded_with_dependencies(&handle) || event.is_modified(&handle) {
            if let Some(asset) = assets.get(&handle)
                && asset.0 != mixer.config
            {
                info!("audio mixer loaded from {}", mixer.path);
                mixer.config = asset.0.clone();
                mixer.dirty = false;
            }
        }
    }
}

/// Scrive il mixer nel Content (`AudioContent::content_dir`). Risponde col
/// file scritto.
pub fn save_mixer(mixer: &mut AudioMixer, content: Option<&AudioContent>, path: Option<String>) -> Result<PathBuf, String> {
    let dir = content.and_then(|c| c.content_dir.clone()).ok_or("the game is not running from a project: the mixer cannot be saved")?;
    let logical = path.unwrap_or_else(|| mixer.path.clone());
    if !logical.ends_with(&format!(".{}", oxide_protocol::audio::MIXER_EXTENSION)) || logical.contains("..") {
        return Err(format!("invalid mixer path {logical:?}"));
    }
    let file = logical.split('/').fold(dir, |path, part| path.join(part));
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::write(&file, to_ron(&mixer.config)).map_err(|err| format!("{}: {err}", file.display()))?;
    mixer.path = logical;
    mixer.dirty = false;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ron_round_trip() {
        let mut config = MixerConfig::default();
        config.buses.push(BusConfig::new("Footsteps", Some("SFX")));
        config.bus_mut("SFX").unwrap().effects.push(BusEffect::default_of("reverb").unwrap());
        let text = to_ron(&config);
        let back: MixerConfig = ron::from_str(&text).unwrap();
        assert_eq!(back, config, "{text}");
    }
}
