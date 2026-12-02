//! Audio: metodi BRP del gioco (`oxide_audio`) e formato del mixer.
//!
//! Il mixer di un progetto è un file RON `.oxmixer` nel Content
//! ([`MixerConfig`]): lo leggono il gioco, l'editor e la CLI, per questo i
//! tipi stanno qui e non nel crate dell'audio. Vedi `docs/audio.md`.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// Nessun parametro. Risponde con [`super::AudioState`]: backend, listener,
    /// bus con i livelli (VU), emitter e voci attive.
    pub const STATE: &str = "oxide.audio.state";
    /// Parametri: [`super::SetBus`]. Volume, mute e solo di un bus.
    pub const SET_BUS: &str = "oxide.audio.set_bus";
    /// Parametri: [`super::AddBus`]. Bus nuovo (sotto Master se non indicato).
    pub const ADD_BUS: &str = "oxide.audio.add_bus";
    /// Parametri: [`super::BusName`]. Toglie un bus custom e i suoi figli.
    pub const REMOVE_BUS: &str = "oxide.audio.remove_bus";
    /// Parametri: [`super::SetEffects`]. Sostituisce gli effetti di un bus.
    pub const SET_EFFECTS: &str = "oxide.audio.set_effects";
    /// Parametri facoltativi: [`super::SaveMixer`]. Scrive il mixer nel
    /// Content; risponde con [`super::MixerSaved`].
    pub const SAVE_MIXER: &str = "oxide.audio.save_mixer";
    /// Parametri: [`super::EmitterCommand`]. Avvia o ferma un emitter.
    pub const EMITTER: &str = "oxide.audio.emitter";
    /// Parametri: [`super::PlayClip`]. Suona una clip del Content (anteprima
    /// o prova di un bus); risponde con `{ "voice": n }`.
    pub const PLAY: &str = "oxide.audio.play";
    /// Nessun parametro. Ferma le clip avviate con [`PLAY`].
    pub const STOP_PREVIEWS: &str = "oxide.audio.stop_previews";
}

/// Percorso del componente degli emitter (per BRP, scene e inspector).
pub const AUDIO_EMITTER: &str = "oxide_audio::emitter::AudioEmitter";
/// Percorso del componente che sceglie il listener.
pub const AUDIO_LISTENER: &str = "oxide_audio::emitter::AudioListener";
/// Estensione dei file del mixer.
pub const MIXER_EXTENSION: &str = "oxmixer";
/// Il mixer che il gioco carica se non ne indica un altro.
pub const DEFAULT_MIXER: &str = "audio/main.oxmixer";
/// I bus che esistono sempre (non si tolgono). Il primo è la radice.
pub const BUILTIN_BUSES: [&str; 5] = ["Master", "Music", "SFX", "UI", "Voice"];

/// Il mixer: un albero di bus con radice `Master`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MixerConfig {
    /// In ordine: un bus viene sempre dopo il suo genitore.
    pub buses: Vec<BusConfig>,
}

impl Default for MixerConfig {
    fn default() -> Self {
        // Master non va in pausa: si fermano i figli che lo chiedono.
        let mut master = BusConfig::new("Master", None);
        master.pause_with_game = false;
        let mut buses = vec![master];
        for name in &BUILTIN_BUSES[1..] {
            let mut bus = BusConfig::new(name, Some("Master"));
            // Musica e interfaccia non si fermano con la pausa del gioco.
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

    /// Rimette in ordine e corregge un mixer letto da file: Master in testa,
    /// i bus predefiniti presenti, genitori esistenti, nomi unici.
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
        // Ordine topologico; un ciclo si spezza appendendo il bus a Master.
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

    /// Il bus e tutti i suoi discendenti.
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

    /// Bus zittiti dal solo: se almeno un bus è in solo, suonano solo quelli
    /// in solo, i loro discendenti e i loro antenati (che li portano a Master).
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
    /// `None` solo per Master.
    pub parent: Option<String>,
    /// Guadagno in decibel (0 = invariato, -60 = silenzio).
    pub volume_db: f32,
    pub muted: bool,
    pub solo: bool,
    /// Le voci del bus si fermano quando il gioco è in pausa (tempo virtuale fermo).
    pub pause_with_game: bool,
    /// Applicati in ordine al segnale del bus.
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

/// Effetti di un bus (quelli che offre kira).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BusEffect {
    /// Passa-basso: toglie le frequenze sopra `cutoff_hz` (suono ovattato).
    LowPass {
        cutoff_hz: f32,
        #[serde(default)]
        resonance: f32,
        #[serde(default = "full_mix")]
        mix: f32,
    },
    /// Passa-alto: toglie le frequenze sotto `cutoff_hz` (radio, telefono).
    HighPass {
        cutoff_hz: f32,
        #[serde(default)]
        resonance: f32,
        #[serde(default = "full_mix")]
        mix: f32,
    },
    /// Riverbero. `feedback` (0..1) è la durata della coda, `damping` (0..1)
    /// quanto si smorzano gli acuti, `mix` (0..1) la quota di segnale riverberato.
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
    /// Nuovo genitore (non per Master).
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
    /// Percorso nel Content; senza, quello da cui è stato caricato.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MixerSaved {
    /// Percorso nel Content.
    pub path: String,
    /// Dove sul disco.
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
    /// Percorso nel Content (`audio/step.ogg`).
    pub clip: String,
    /// Bus; senza, `UI` (le anteprime non vanno in pausa col gioco).
    #[serde(default)]
    pub bus: Option<String>,
    /// Posizione nel mondo: con questa la clip è spaziale.
    #[serde(default)]
    pub position: Option<[f32; 3]>,
    #[serde(default)]
    pub volume_db: f32,
    #[serde(default)]
    pub looping: bool,
}

/// Lo stato dell'audio letto dal gioco.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AudioState {
    /// `"device"` se suona sulla scheda audio, `"silent"` se non ce n'è
    /// (il mixer funziona lo stesso, senza uscita).
    pub backend: String,
    pub sample_rate: u32,
    /// Il file del mixer nel Content e se ci sono modifiche non salvate.
    pub mixer_path: String,
    pub mixer_dirty: bool,
    pub listener: Option<ListenerRow>,
    pub buses: Vec<BusState>,
    pub emitters: Vec<EmitterRow>,
    /// Voci in riproduzione (emitter più colpi singoli).
    pub voices: usize,
    /// Il gioco è in pausa: i bus con `pause_with_game` sono fermi.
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
    /// Zittito da mute (suo o di un antenato) o dal solo di un altro bus.
    pub silenced: bool,
    /// Picco recente per canale, in dBFS (-60 = silenzio).
    pub peak_db: [f32; 2],
    /// Valore efficace recente, in dBFS.
    pub rms_db: [f32; 2],
    /// Voci che suonano direttamente su questo bus.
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
    /// Distanza dal listener (solo emitter spaziali).
    pub distance: Option<f32>,
    /// Rapporto di velocità applicato dal doppler (1 = nessuno).
    pub doppler: f32,
    /// Errore di caricamento della clip, se c'è.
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
