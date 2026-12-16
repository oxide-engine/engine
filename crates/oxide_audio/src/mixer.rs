//! Buses and mixer.
//!
//! Each bus is a kira sub-track under that of its parent; Master
//! sits under the main track. At the end of each bus's effects there are
//! the fader (volume and mute, as a kira effect) and the meter: the VU is
//! therefore after the fader, as in a real mixer.
//!
//! Volume, mute, solo and effects already present change on the fly. If the
//! shape of the mixer changes (buses added or removed, parents, type or number of effects)
//! the tracks are rebuilt and the emitters that were playing restart.
//!
//! The configuration lives in a `.oxmixer` file (RON) in the Content: it is loaded
//! as an asset, so it is hot-reloaded when the editor reimports it.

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

/// The game's mixer: current configuration and where it comes from.
#[derive(Resource, Debug, Clone)]
pub struct AudioMixer {
    pub config: MixerConfig,
    /// Path in the Content of the mixer file.
    pub path: String,
    /// Changes made live (editor, game) not yet saved.
    pub dirty: bool,
    /// Player volumes (game settings), linear from 0 to 1, by
    /// bus name. They multiply the bus volume without changing it: they do not
    /// end up in the `.oxmixer` and do not make it need saving.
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
    /// Changes the configuration from code (or from the editor): it is applied
    /// the next frame and the mixer is marked as needing a save.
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

/// Where the project's Content is in development (to save the mixer) and
/// which files it contains. Filled by `oxide_runtime`; without a project (tests,
/// shipped game) the mixer is not saved and the default one is used.
#[derive(Resource, Clone, Default)]
pub struct AudioContent {
    pub content_dir: Option<PathBuf>,
    /// `true` if the logical path exists among the project's assets.
    pub exists: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
}

impl AudioContent {
    fn has(&self, logical: &str) -> bool {
        self.exists.as_ref().is_some_and(|exists| exists(logical))
    }
}

/// The loaded `.oxmixer` file.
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

/// Reads an `.oxmixer` file (and normalises it: Master first, default
/// buses present, valid parents).
pub fn from_ron(text: &str) -> Result<MixerConfig, String> {
    let mut config: MixerConfig = ron::from_str(text).map_err(|err| err.to_string())?;
    config.normalize();
    Ok(config)
}

/// RON text of the mixer, as the editor writes it.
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

/// The kira tracks of the buses, in the same order as the configuration.
#[derive(Default)]
pub(crate) struct MixerTracks {
    pub buses: Vec<BusTrack>,
    pub line_in: Option<LineInTrack>,
    /// Signature of the mixer's shape the tracks were built with.
    shape: Vec<(String, Option<String>, Vec<&'static str>)>,
    /// Grows at each rebuild: voices of old generations are dead.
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
        // The player's volume (linear) is added in decibels.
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

    /// Brings the tracks to the configuration. `true` if they were rebuilt.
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
        // The old tracks (and with them the voices) disappear with their handles.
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
                    // Positions must stay aligned with the configuration.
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
        // Different type: the shape changed and the tracks were already rebuilt.
        _ => {}
    }
}

/// Loads the mixer file at startup, if the project has one.
pub(crate) fn load_mixer_file(mut mixer: ResMut<AudioMixer>, content: Option<Res<AudioContent>>, server: Res<AssetServer>) {
    let Some(content) = content else { return };
    if mixer.handle.is_none() && content.has(&mixer.path) {
        mixer.handle = Some(server.load(mixer.path.clone()));
    }
}

/// The mixer file loaded or reloaded (reimport from the editor) takes the
/// place of the current configuration.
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

/// Writes the mixer to the Content (`AudioContent::content_dir`). Answers with the
/// file written.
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
