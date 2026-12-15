//! Live module (see `docs/live.md`): audio analysis, the musical clock, the
//! game-level music player, runtime level change, MIDI/OSC controllers and
//! the executable Tarsia patches.
//!
//! The first four always exist in a game with audio (`oxide_audio`,
//! `oxide_runtime`); controllers and patches need the `live` feature of
//! `oxide_runtime` (crate `oxide_live`). The editor reads everything here for
//! the Live panel and forwards the `live.*`, `music.*` and `level.*` control
//! methods.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Answers with [`super::AnalysisState`].
    pub const ANALYSIS: &str = "oxide.audio.analysis";
    /// Optional [`super::ClockSet`]; answers with [`super::ClockState`].
    pub const CLOCK: &str = "oxide.audio.clock";
    /// No parameters: one tap of tap tempo. Answers with [`super::ClockState`].
    pub const CLOCK_TAP: &str = "oxide.audio.clock.tap";
    /// Optional [`super::LineInQuery`]; answers with [`super::LineInState`]:
    /// the line-in or microphone input (devices, status, levels). Its settings
    /// are the console variables `a.line_in.*`.
    pub const LINE_IN: &str = "oxide.audio.line_in";
    /// No parameters. Answers with [`super::MusicState`].
    pub const MUSIC: &str = "oxide.audio.music";
    /// [`super::MusicPlay`] → [`super::MusicState`]: play, crossfade or queue a track.
    pub const MUSIC_PLAY: &str = "oxide.audio.music.play";
    /// [`super::MusicStop`] → [`super::MusicState`].
    pub const MUSIC_STOP: &str = "oxide.audio.music.stop";

    /// [`super::LevelOpen`] → [`super::LevelState`]: opens a level at runtime.
    pub const LEVEL_OPEN: &str = "oxide.level.open";
    /// No parameters. Answers with [`super::LevelState`].
    pub const LEVEL: &str = "oxide.level.current";

    /// No parameters. Answers with [`super::LiveState`]: everything the Live
    /// panel shows (analysis, clock, music, controllers, patches).
    pub const STATE: &str = "oxide.live.state";
    /// No parameters. Answers with [`super::ControllerState`].
    pub const CONTROLLERS: &str = "oxide.live.controllers";
    /// [`super::MidiConnect`] → [`super::ControllerState`]: opens (or closes)
    /// MIDI input ports.
    pub const MIDI_CONNECT: &str = "oxide.live.midi.connect";
    /// [`super::OscListen`] → [`super::ControllerState`]: the UDP port OSC
    /// listens on (`0` closes it).
    pub const OSC_LISTEN: &str = "oxide.live.osc.listen";
    /// [`super::LearnRequest`] → [`super::ControllerState`]: the next MIDI or
    /// OSC message becomes the control `name`. `{ "cancel": true }` stops.
    pub const LEARN: &str = "oxide.live.learn";
    /// [`super::MappingEdit`] → [`super::ControllerState`]: sets, renames or
    /// removes a named control by hand.
    pub const MAPPING: &str = "oxide.live.mapping";
    /// No parameters. Answers with `Vec<`[`super::PatchRow`]`>`.
    pub const PATCHES: &str = "oxide.live.patches";
    /// [`super::PatchSet`] → [`super::PatchRow`]: enables or disables a patch.
    pub const PATCH_SET: &str = "oxide.live.patch.set";
    /// [`super::EntityQuery`] → [`super::EntityBindings`]: the bindings that
    /// drive an entity, with their current values (Details panel).
    pub const ENTITY: &str = "oxide.live.entity";
    /// [`super::LevelPatchesSet`] → [`super::LevelPatchesResult`]: the level
    /// patches that run in the open level (saved with it, on the "Live
    /// Settings" entity, created when missing).
    pub const LEVEL_PATCHES: &str = "oxide.live.level_patches";
    /// [`super::PatchValuesQuery`] → [`super::PatchValues`]: the value of
    /// every node of a running patch this frame (live values of the patch graph).
    pub const PATCH_VALUES: &str = "oxide.live.patch.values";
}

/// Normalised levels of one mixer bus, measured before its fader.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct BusAnalysis {
    pub bus: String,
    /// RMS and peak, 0..1 (−60 dBFS..0 dBFS).
    pub rms: f32,
    pub peak: f32,
    /// Low (20–250 Hz), mid (250 Hz–4 kHz), high (4–16 kHz), 0..1.
    pub low: f32,
    pub mid: f32,
    pub high: f32,
    /// Logarithmic bands from 30 Hz to 16 kHz, 0..1.
    pub spectrum: Vec<f32>,
    /// An onset (hit) this frame, overall and per band.
    pub onset: bool,
    pub onset_low: bool,
    pub onset_mid: bool,
    pub onset_high: bool,
    /// Seconds since the last onset of the low band (kick).
    pub since_kick: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct AnalysisState {
    pub buses: Vec<BusAnalysis>,
    /// Tempo estimated from the onsets of the analysed bus (`bpm_bus`), 0 if unknown.
    pub bpm: f32,
    /// 0..1: how regular the onsets are.
    pub bpm_confidence: f32,
    pub bpm_bus: String,
    /// The bus chosen for the tempo; empty: automatic (Music while it has
    /// signal, then Line In, then Master).
    #[serde(default)]
    pub tempo_bus: String,
    pub sample_rate: u32,
}

/// Name of the bus the line-in or microphone feeds (`audio.bus("Line In")`).
pub const LINE_IN_BUS: &str = "Line In";

/// What the line-in input is doing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum LineInStatus {
    /// `a.line_in.enabled` is off.
    #[default]
    Off,
    /// Looking for the device and opening it.
    Opening,
    /// Sound arrives.
    Running,
    /// The device is not connected (or there is no input at all): it opens
    /// again by itself when it comes back.
    NoDevice,
    /// The device is there but could not be opened or stopped working; it is
    /// tried again every few seconds.
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LineInQuery {
    /// Lists the input devices again now (they are also listed every few
    /// seconds while the input is on).
    #[serde(default)]
    pub refresh: bool,
}

/// The line-in or microphone input of the game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LineInState {
    pub enabled: bool,
    /// The chosen device (a name or part of it); empty: the system default.
    pub device: String,
    /// The device in use.
    pub active_device: Option<String>,
    /// Input devices of this computer.
    pub devices: Vec<String>,
    pub default_device: Option<String>,
    pub gain_db: f32,
    /// The input is heard through the mixer.
    pub monitor: bool,
    pub status: LineInStatus,
    /// Why it is not running, in words for the user.
    pub message: Option<String>,
    /// Format of the device (the mixer resamples it).
    pub sample_rate: u32,
    pub channels: u16,
    /// Peak of the input after the gain, dBFS (−60 = silence or below).
    pub input_peak_db: f32,
    /// The device itself reached full scale in the last second (lower the level at the source).
    pub clipping: bool,
}

/// Where the clock takes its tempo and position from.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClockSource {
    /// Set by hand, tap tempo or code.
    #[default]
    Internal,
    /// The track of the music player (when it has a tempo).
    Music,
    /// The tempo estimated by the audio analysis.
    Analysis,
    /// MIDI clock from a controller or another program.
    MidiClock,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ClockState {
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub playing: bool,
    /// Position in beats since the start.
    pub beats: f64,
    /// Bar (from 0) and beat in the bar (from 0).
    pub bar: i64,
    pub beat_in_bar: u32,
    /// 0..1 inside the beat.
    pub phase: f64,
    pub source: ClockSource,
    /// Follows the tempo estimated by the analysis when the music has none.
    pub follow_analysis: bool,
    pub taps: u32,
}

/// Every field is optional: only those given change.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ClockSet {
    #[serde(default)]
    pub bpm: Option<f64>,
    #[serde(default)]
    pub beats_per_bar: Option<u32>,
    #[serde(default)]
    pub playing: Option<bool>,
    /// Jumps to this position (in beats).
    #[serde(default)]
    pub beats: Option<f64>,
    #[serde(default)]
    pub source: Option<ClockSource>,
    #[serde(default)]
    pub follow_analysis: Option<bool>,
    /// The bus whose hits give the estimated tempo (`"Line In"`, `"Music"`…);
    /// empty: automatic.
    #[serde(default)]
    pub tempo_bus: Option<String>,
}

/// When a queued track (or a level change) starts.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Quantize {
    #[default]
    Now,
    NextBeat,
    NextBar,
    /// When the current track ends (music only).
    End,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MusicPlay {
    /// Content path of the track.
    pub path: String,
    /// Fade-in (and crossfade with the current track), seconds.
    #[serde(default)]
    pub fade: f32,
    #[serde(default)]
    pub at: Quantize,
    /// Tempo of the track, overriding its analysis (`<track>.oxbeat`); the
    /// clock follows the analysis, or this tempo for a track without one.
    #[serde(default)]
    pub bpm: Option<f64>,
    #[serde(default = "yes")]
    pub looping: bool,
    #[serde(default)]
    pub volume_db: f32,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MusicStop {
    #[serde(default)]
    pub fade: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MusicTrackState {
    pub path: String,
    pub position: f64,
    pub duration: f64,
    /// The tempo in use: the override of the request, or the analysis.
    pub bpm: Option<f64>,
    pub looping: bool,
    /// Still loading, or waiting for its beat/bar.
    pub pending: bool,
    /// The track has an analysis (`<track>.oxbeat`).
    #[serde(default)]
    pub analysed: bool,
    /// Where the playback is in the structure of the track (analysed tracks).
    #[serde(default)]
    pub structure: Option<crate::track::TrackPosition>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MusicState {
    pub current: Option<MusicTrackState>,
    pub queued: Option<MusicTrackState>,
    pub fading: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LevelOpen {
    /// Content path of the level (`.scn.ron`).
    pub path: String,
    #[serde(default)]
    pub at: Quantize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LevelState {
    /// The level opened at runtime last, if any.
    pub path: Option<String>,
    /// Grows at every runtime level change.
    pub generation: u64,
    pub pending: Option<String>,
}

/// A MIDI or OSC message, as shown in the Live panel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ControllerMessage {
    /// `midi` or `osc`.
    pub kind: String,
    /// `cc 1/21`, `note 1/60`, `bend 1`, `/fader/1`.
    pub source: String,
    pub value: f32,
    /// Seconds since the game started.
    pub time: f64,
}

/// A named control made by MIDI learn (or by hand): `midi.control("name")`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ControlMapping {
    pub name: String,
    /// `cc 1/21`, `note 1/60`, `bend 1` or an OSC address.
    pub source: String,
    pub value: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ControllerState {
    /// Whether this game has MIDI and OSC input (the `live` feature).
    pub available: bool,
    pub midi_ports: Vec<String>,
    pub midi_connected: Vec<String>,
    pub osc_port: Option<u16>,
    pub recent: Vec<ControllerMessage>,
    pub mappings: Vec<ControlMapping>,
    /// The control MIDI learn is waiting for.
    pub learning: Option<String>,
    pub error: Option<String>,
    /// MIDI output ports of this computer (for MIDI clock out).
    #[serde(default)]
    pub midi_outputs: Vec<String>,
    /// The port MIDI clock is sent to (`live.midi_clock_out`), when open.
    #[serde(default)]
    pub clock_out: Option<String>,
    #[serde(default)]
    pub clock_out_error: Option<String>,
    /// MIDI clock pulses received in the last second (24 per beat).
    #[serde(default)]
    pub clock_in_pulses: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MidiConnect {
    /// Port names (or parts of them); empty with `all: false` closes every port.
    #[serde(default)]
    pub ports: Vec<String>,
    #[serde(default)]
    pub all: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct OscListen {
    pub port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LearnRequest {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cancel: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MappingEdit {
    pub name: String,
    /// New source (`cc 1/21`, `note 1/60`, `bend 1`, `/osc/address`).
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub rename: Option<String>,
    #[serde(default)]
    pub remove: bool,
}

/// A signal of a patch with its value this frame.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SignalRow {
    pub name: String,
    /// One number, or 3–4 for vectors and colours.
    pub value: Vec<f32>,
}

/// A `bind` of a patch.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct BindRow {
    /// The destination as written (`Light("Stage Wash").intensity`).
    pub target: String,
    pub value: Vec<f32>,
    /// Entities (or the cvar/material) it writes to now; empty if not found.
    pub entities: Vec<u64>,
    /// Writing now (patch enabled, destination found, game playing).
    pub active: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PatchRow {
    pub name: String,
    pub script: String,
    /// `@persistent`: survives level changes.
    pub persistent: bool,
    pub enabled: bool,
    /// Runs in the open level: `@persistent`, or chosen by the level (or the
    /// level chooses none).
    #[serde(default = "yes")]
    pub in_level: bool,
    pub signals: Vec<SignalRow>,
    pub binds: Vec<BindRow>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PatchSet {
    pub patch: String,
    pub enabled: bool,
}

/// Type path of the component that holds the level's choice of patches
/// (`oxide_live::LevelPatches`, on the "Live Settings" entity).
pub const LEVEL_PATCHES_COMPONENT: &str = "oxide_live::patches::LevelPatches";
/// The music of a level (`oxide_audio::music::LevelMusic`), on its Level
/// Settings entity.
pub const LEVEL_MUSIC_COMPONENT: &str = "oxide_audio::music::LevelMusic";

/// The level's choice of patches.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LevelPatchesState {
    /// The "Live Settings" entity that holds it.
    pub entity: u64,
    /// Names of the level patches that run here; empty: all of them.
    pub patches: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LevelPatchesSet {
    pub patches: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LevelPatchesResult {
    pub entity: u64,
    /// The entity did not exist: it was spawned now.
    pub created: bool,
    pub before: Vec<String>,
    pub patches: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PatchValuesQuery {
    pub patch: String,
}

/// The values of the nodes of a running patch, in the order of its program.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PatchValues {
    pub patch: String,
    /// Identifies the compiled program: values match the editor's compile
    /// of the same text only when the shapes are equal.
    pub shape: u64,
    /// One entry per node: one number, or 3–4 for vectors and colours.
    pub values: Vec<Vec<f32>>,
    /// The patch runs now (enabled and in this level).
    pub running: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct EntityQuery {
    pub entity: u64,
}

/// One bind that writes to an entity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct EntityBinding {
    pub patch: String,
    pub target: String,
    /// The field it drives (`PointLight.intensity`).
    pub field: String,
    pub value: Vec<f32>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct EntityBindings {
    pub entity: u64,
    pub bindings: Vec<EntityBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LiveState {
    pub analysis: AnalysisState,
    pub clock: ClockState,
    pub music: MusicState,
    pub level: LevelState,
    pub controllers: ControllerState,
    pub patches: Vec<PatchRow>,
    /// Bindings write to the scene only while playing (or in a game outside
    /// the editor).
    pub applying: bool,
    /// The open level's choice of patches, if it has one.
    #[serde(default)]
    pub level_patches: Option<LevelPatchesState>,
    #[serde(default)]
    pub line_in: LineInState,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_play_defaults_loop() {
        let play: MusicPlay = serde_json::from_str(r#"{ "path": "audio/track.wav", "at": "next_bar" }"#).unwrap();
        assert!(play.looping);
        assert_eq!(play.at, Quantize::NextBar);
        assert_eq!(play.fade, 0.0);
    }

    #[test]
    fn clock_set_is_partial() {
        let set: ClockSet = serde_json::from_str(r#"{ "bpm": 128 }"#).unwrap();
        assert_eq!(set.bpm, Some(128.0));
        assert!(set.playing.is_none());
        let source: ClockSource = serde_json::from_str(r#""midi_clock""#).unwrap();
        assert_eq!(source, ClockSource::MidiClock);
    }
}
