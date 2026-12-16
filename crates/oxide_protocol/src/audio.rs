//! Audio: the game's BRP methods (`oxide_audio`) and the mixer format.
//!
//! A project's mixer is a RON file `.oxmixer` in the Content
//! ([`MixerConfig`]): the game, the editor and the CLI read it, which is why the
//! types live here and not in the audio crate. See `docs/audio.md`.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Replies with [`super::AudioState`]: backend, listener,
    /// buses with their levels (VU), emitters and active voices.
    pub const STATE: &str = "oxide.audio.state";
    /// Parameters: [`super::SetBus`]. Volume, mute and solo of a bus.
    pub const SET_BUS: &str = "oxide.audio.set_bus";
    /// Parameters: [`super::AddBus`]. New bus (under Master if not specified).
    pub const ADD_BUS: &str = "oxide.audio.add_bus";
    /// Parameters: [`super::BusName`]. Removes a custom bus and its children.
    pub const REMOVE_BUS: &str = "oxide.audio.remove_bus";
    /// Parameters: [`super::SetEffects`]. Replaces the effects of a bus.
    pub const SET_EFFECTS: &str = "oxide.audio.set_effects";
    /// Optional parameters: [`super::SaveMixer`]. Writes the mixer into the
    /// Content; replies with [`super::MixerSaved`].
    pub const SAVE_MIXER: &str = "oxide.audio.save_mixer";
    /// Parameters: [`super::EmitterCommand`]. Starts or stops an emitter.
    pub const EMITTER: &str = "oxide.audio.emitter";
    /// Parameters: [`super::PlayClip`]. Plays a clip from the Content (preview
    /// or test of a bus); replies with `{ "voice": n }`.
    pub const PLAY: &str = "oxide.audio.play";
    /// No parameters. Stops the clips started with [`PLAY`].
    pub const STOP_PREVIEWS: &str = "oxide.audio.stop_previews";
}

/// Path of the emitter component (for BRP, scenes and inspector).
pub const AUDIO_EMITTER: &str = "oxide_audio::emitter::AudioEmitter";
/// Path of the component that picks the listener.
pub const AUDIO_LISTENER: &str = "oxide_audio::emitter::AudioListener";
/// Extension of the mixer files.
pub const MIXER_EXTENSION: &str = "oxmixer";
/// The mixer the game loads if it does not name another.
pub const DEFAULT_MIXER: &str = "audio/main.oxmixer";
/// The buses that always exist (they cannot be removed). The first is the root.
pub const BUILTIN_BUSES: [&str; 5] = ["Master", "Music", "SFX", "UI", "Voice"];

/// The mixer: a tree of buses rooted at `Master`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MixerConfig {
    /// In order: a bus always comes after its parent.
    pub buses: Vec<BusConfig>,
}

impl Default for MixerConfig {
    fn default() -> Self {
        // Master does not pause: the children that ask for it stop.
        let mut master = BusConfig::new("Master", None);
        master.pause_with_game = false;
        let mut buses = vec![master];
        for name in &BUILTIN_BUSES[1..] {
            let mut bus = BusConfig::new(name, Some("Master"));
            // Music and interface do not stop with the game's pause.
            bus.pause_with_game = !matches!(*name, "Music" | "UI");
            buses.push(bus);
        }
        Self { buses }
    }
}

impl MixerConfig {
    pub fn bus(&self, name: &str) -> Option<&BusConfig> {
        self.buses.iter().find(|bus| bus.name == name)
    }

    pub fn bus_mut(&mut self, name: &str) -> Option<&mut BusConfig> {
        self.buses.iter_mut().find(|bus| bus.name == name)
    }

    /// Puts a mixer read from a file back in order and fixes it: Master first,
    /// the predefined buses present, existing parents, unique names.
    pub fn normalize(&mut self) {
        let mut seen = std::collections::HashSet::new();
        self.buses.retain(|bus| !bus.name.is_empty() && seen.insert(bus.name.clone()));
        for (index, name) in BUILTIN_BUSES.iter().enumerate() {
            if self.bus(name).is_none() {
                let mut defaults = MixerConfig::default();
                let bus = defaults.buses.remove(index);
                self.buses.push(bus);
            }
        }
        if let Some(master) = self.bus_mut("Master") {
            master.parent = None;
        }
        let names: std::collections::HashSet<String> = self.buses.iter().map(|b| b.name.clone()).collect();
        for bus in &mut self.buses {
            if bus.name != "Master" && !bus.parent.as_ref().is_some_and(|p| names.contains(p) && *p != bus.name) {
                bus.parent = Some("Master".to_owned());
            }
        }
        // Topological order; a cycle is broken by appending the bus to Master.
        let mut ordered: Vec<BusConfig> = Vec::with_capacity(self.buses.len());
        let mut pending = std::mem::take(&mut self.buses);
        while !pending.is_empty() {
            let before = pending.len();
            pending.retain(|bus| {
                let ready = match &bus.parent {
                    None => true,
                    Some(parent) => ordered.iter().any(|b| &b.name == parent),
                };
                if ready {
                    ordered.push(bus.clone());
                }
                !ready
            });
            if pending.len() == before {
                let mut bus = pending.remove(0);
                bus.parent = Some("Master".to_owned());
                pending.insert(0, bus);
            }
        }
        self.buses = ordered;
    }

    /// The bus and all its descendants.
    pub fn subtree(&self, name: &str) -> Vec<String> {
        let mut out = vec![name.to_owned()];
        let mut index = 0;
        while index < out.len() {
            let current = out[index].clone();
            out.extend(self.buses.iter().filter(|b| b.parent.as_deref() == Some(current.as_str())).map(|b| b.name.clone()));
            index += 1;
        }
        out
    }

    /// Buses silenced by solo: if at least one bus is soloed, only the soloed
    /// ones play, with their descendants and their ancestors (which lead to Master).
    pub fn silenced_by_solo(&self) -> std::collections::HashSet<String> {
        let soloed: Vec<&BusConfig> = self.buses.iter().filter(|b| b.solo).collect();
        if soloed.is_empty() {
            return Default::default();
        }
        let mut audible = std::collections::HashSet::new();
        for bus in soloed {
            audible.extend(self.subtree(&bus.name));
            let mut parent = bus.parent.clone();
            while let Some(name) = parent {
                parent = self.bus(&name).and_then(|b| b.parent.clone());
                audible.insert(name);
            }
        }
        self.buses.iter().map(|b| b.name.clone()).filter(|name| !audible.contains(name)).collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BusConfig {
    pub name: String,
    /// `None` only for Master.
    pub parent: Option<String>,
    /// Gain in decibels (0 = unchanged, -60 = silence).
    pub volume_db: f32,
    pub muted: bool,
    pub solo: bool,
    /// The voices of the bus stop when the game is paused (virtual time stopped).
    pub pause_with_game: bool,
    /// Applied in order to the signal of the bus.
    pub effects: Vec<BusEffect>,
}

impl Default for BusConfig {
    fn default() -> Self {
        Self::new("Bus", Some("Master"))
    }
}

impl BusConfig {
    pub fn new(name: &str, parent: Option<&str>) -> Self {
        Self {
            name: name.to_owned(),
            parent: parent.map(str::to_owned),
            volume_db: 0.0,
            muted: false,
            solo: false,
            pause_with_game: true,
            effects: Vec::new(),
        }
    }
}

/// Effects of a bus (those kira offers).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BusEffect {
    /// Low-pass: removes the frequencies above `cutoff_hz` (muffled sound).
    LowPass {
        cutoff_hz: f32,
        #[serde(default)]
        resonance: f32,
        #[serde(default = "full_mix")]
        mix: f32,
    },
    /// High-pass: removes the frequencies below `cutoff_hz` (radio, telephone).
    HighPass {
        cutoff_hz: f32,
        #[serde(default)]
        resonance: f32,
        #[serde(default = "full_mix")]
        mix: f32,
    },
    /// Reverb. `feedback` (0..1) is the length of the tail, `damping` (0..1)
    /// how much the highs are damped, `mix` (0..1) the share of reverberated signal.
    Reverb {
        feedback: f32,
        damping: f32,
        #[serde(default = "full_mix")]
        stereo_width: f32,
        mix: f32,
    },
}

fn full_mix() -> f32 {
    1.0
}

impl BusEffect {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::LowPass { .. } => "low_pass",
            Self::HighPass { .. } => "high_pass",
            Self::Reverb { .. } => "reverb",
        }
    }

    pub fn default_of(kind: &str) -> Option<Self> {
        Some(match kind {
            "low_pass" => Self::LowPass { cutoff_hz: 1200.0, resonance: 0.0, mix: 1.0 },
            "high_pass" => Self::HighPass { cutoff_hz: 400.0, resonance: 0.0, mix: 1.0 },
            "reverb" => Self::Reverb { feedback: 0.8, damping: 0.3, stereo_width: 1.0, mix: 0.35 },
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SetBus {
    pub bus: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_db: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solo: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_with_game: Option<bool>,
    /// New parent (not for Master).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AddBus {
    pub name: String,
    #[serde(default)]
    pub parent: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BusName {
    pub bus: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SetEffects {
    pub bus: String,
    pub effects: Vec<BusEffect>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SaveMixer {
    /// Path in the Content; without it, the one it was loaded from.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MixerSaved {
    /// Path in the Content.
    pub path: String,
    /// Where on disk.
    pub file: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EmitterAction {
    Play,
    Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmitterCommand {
    pub entity: u64,
    pub action: EmitterAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PlayClip {
    /// Path in the Content (`audio/step.ogg`).
    pub clip: String,
    /// Bus; without it, `UI` (previews do not pause with the game).
    #[serde(default)]
    pub bus: Option<String>,
    /// Position in the world: with this the clip is spatial.
    #[serde(default)]
    pub position: Option<[f32; 3]>,
    #[serde(default)]
    pub volume_db: f32,
    #[serde(default)]
    pub looping: bool,
}

/// The state of the audio read from the game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AudioState {
    /// `"device"` if it plays on the sound card, `"silent"` if there is none
    /// (the mixer works all the same, without output).
    pub backend: String,
    pub sample_rate: u32,
    /// The mixer file in the Content and whether there are unsaved changes.
    pub mixer_path: String,
    pub mixer_dirty: bool,
    pub listener: Option<ListenerRow>,
    pub buses: Vec<BusState>,
    pub emitters: Vec<EmitterRow>,
    /// Voices playing (emitters plus one-shots).
    pub voices: usize,
    /// The game is paused: buses with `pause_with_game` are stopped.
    pub game_paused: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ListenerRow {
    pub entity: u64,
    pub name: String,
    pub position: [f32; 3],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BusState {
    #[serde(flatten)]
    pub config: BusConfig,
    /// Silenced by mute (its own or an ancestor's) or by the solo of another bus.
    pub silenced: bool,
    /// Recent peak per channel, in dBFS (-60 = silence).
    pub peak_db: [f32; 2],
    /// Recent effective value, in dBFS.
    pub rms_db: [f32; 2],
    /// Voices playing directly on this bus.
    pub voices: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmitterRow {
    pub entity: u64,
    pub name: String,
    pub clip: String,
    pub bus: String,
    pub playing: bool,
    pub spatial: bool,
    pub position: [f32; 3],
    /// Distance from the listener (spatial emitters only).
    pub distance: Option<f32>,
    /// Speed ratio applied by the doppler (1 = none).
    pub doppler: f32,
    /// Loading error of the clip, if any.
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_solo() {
        let mut mixer: MixerConfig = MixerConfig {
            buses: vec![
                BusConfig::new("Footsteps", Some("SFX")),
                BusConfig::new("Orphan", Some("Missing")),
                BusConfig::new("Master", Some("SFX")),
            ],
        };
        mixer.normalize();
        assert_eq!(mixer.buses[0].name, "Master");
        assert!(mixer.buses[0].parent.is_none());
        let pos = |name: &str| mixer.buses.iter().position(|b| b.name == name).unwrap();
        assert!(pos("SFX") < pos("Footsteps"));
        assert_eq!(mixer.bus("Orphan").unwrap().parent.as_deref(), Some("Master"));
        assert_eq!(mixer.buses.len(), 7);

        mixer.bus_mut("Footsteps").unwrap().solo = true;
        let silenced = mixer.silenced_by_solo();
        assert!(!silenced.contains("Footsteps") && !silenced.contains("SFX") && !silenced.contains("Master"));
        assert!(silenced.contains("Music") && silenced.contains("Orphan"));

        let json = serde_json::to_string(&BusEffect::default_of("reverb").unwrap()).unwrap();
        assert!(json.contains("\"type\":\"reverb\""));
    }
}
