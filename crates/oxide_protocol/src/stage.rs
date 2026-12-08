//! The virtual stage of the Live module (`docs/live.md`, "Palco virtuale"):
//! DMX fixtures with Art-Net/sACN, projectors, screens and simulated lasers
//! with their safety. Everything here needs the `live` feature of
//! `oxide_runtime` (crate `oxide_live`).

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Answers with [`super::StageState`]: devices, DMX ports,
    /// laser safety.
    pub const STATE: &str = "oxide.live.stage";
    /// [`super::DmxQuery`] → [`super::DmxMonitor`]: channel values of the
    /// universes (input from a console and output of the game).
    pub const DMX: &str = "oxide.live.dmx";
    /// [`super::DmxConfig`] → [`super::DmxPorts`]: Art-Net/sACN input and output.
    pub const DMX_CONFIG: &str = "oxide.live.dmx.config";
    /// [`super::DmxInject`] → [`super::DmxPorts`]: channel values received as
    /// if a console had sent them (tests, scripts).
    pub const DMX_INJECT: &str = "oxide.live.dmx.inject";
    /// No parameters. Answers with `Vec<`[`super::ProfileRow`]`>`.
    pub const PROFILES: &str = "oxide.live.profiles";
    /// [`super::LaserArm`] → [`super::LaserSafetyState`]: arms or disarms
    /// the laser outputs. Lasers are always disarmed when the game starts.
    pub const LASER_ARM: &str = "oxide.live.laser.arm";
    /// No parameters: emergency stop. Every laser blanks at once and the
    /// outputs stay disarmed until armed again.
    pub const LASER_STOP: &str = "oxide.live.laser.stop";
    /// [`super::LaserFrameIn`] → [`super::LaserRow`]: a point frame for a laser
    /// whose source is the network.
    pub const LASER_FRAME: &str = "oxide.live.laser.frame";
}

/// The kinds of stage devices (Add menu, Outliner, `Fixture("…")` and the
/// other destinations of the patches).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    #[default]
    Fixture,
    Projector,
    Screen,
    Laser,
    LaserZone,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FixtureRow {
    pub entity: u64,
    pub name: String,
    pub profile: String,
    /// `spot`, `wash`, `bar`, `dimmer`.
    pub kind: String,
    /// sACN numbering: the first universe is 1 (Art-Net universe 0).
    pub universe: u16,
    /// First channel, 1..512.
    pub address: u16,
    pub channels: u16,
    /// Where the values of this frame come from: `fixture` (its own
    /// settings), `dmx` (a console), `patch`.
    pub source: String,
    /// 0..1.
    pub dimmer: f32,
    /// Linear RGB of the beam (before the dimmer).
    pub color: [f32; 3],
    /// Degrees, from the centre of the range.
    pub pan: f32,
    pub tilt: f32,
    /// Beam angle in degrees.
    pub zoom: f32,
    pub gobo: u8,
    /// Flashes per second, 0 = off.
    pub strobe: f32,
    /// The profile was not found: the fixture uses a dimmer only.
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProjectorRow {
    pub entity: u64,
    pub name: String,
    /// `test_pattern`, `image <path>`, `camera <name>`.
    pub source: String,
    pub brightness: f32,
    /// Horizontal throw angle in degrees.
    pub fov: f32,
    pub enabled: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ScreenRow {
    pub entity: u64,
    pub name: String,
    pub source: String,
    pub brightness: f32,
    pub size: [f32; 2],
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LaserRow {
    pub entity: u64,
    pub name: String,
    /// `pattern <shape>`, `ilda <path>`, `network`.
    pub source: String,
    /// Points in the frame of this frame (after the source).
    pub points: u32,
    /// Points drawn after safety (not blanked).
    pub visible: u32,
    /// How many times a second the galvos can redraw the frame.
    pub refresh_hz: f32,
    /// Mean distance between where a point should go and where the
    /// simulated galvos get, in fractions of the scan field.
    pub galvo_error: f32,
    /// Points cut by a forbidden zone this frame.
    pub cut_by_zones: u32,
    /// Points dimmed by a zone with a power limit.
    pub limited_by_zones: u32,
    /// Highest power of a point after the limits, 0..1.
    pub power: f32,
    /// Why the frame cannot be drawn as it is (flicker, galvos too slow,
    /// scan too small): shown in the Live panel and in Details.
    pub warnings: Vec<String>,
    /// The laser emits now (armed, not stopped, frame safe).
    pub emitting: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ZoneRow {
    pub entity: u64,
    pub name: String,
    /// `forbidden` or `limit`.
    pub kind: String,
    /// For `limit`: the highest power inside, 0..1.
    pub max_power: f32,
}

/// Laser safety, the same for the simulation and (later) the real outputs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LaserSafetyState {
    /// Explicitly armed by a person. False when the game starts.
    pub armed: bool,
    /// The emergency stop was pressed and nobody armed again since.
    pub stopped: bool,
    /// Why the outputs are blanked now, if they are.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct StageState {
    pub fixtures: Vec<FixtureRow>,
    pub projectors: Vec<ProjectorRow>,
    pub screens: Vec<ScreenRow>,
    pub lasers: Vec<LaserRow>,
    pub zones: Vec<ZoneRow>,
    pub safety: LaserSafetyState,
    pub dmx: DmxPorts,
}

/// How DMX leaves the game.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DmxOutput {
    #[default]
    Off,
    ArtNet,
    Sacn,
}

/// The DMX ports and what arrives on them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DmxPorts {
    /// UDP port of the Art-Net input (`None` = closed).
    pub artnet_port: Option<u16>,
    /// UDP port of the sACN input (`None` = closed).
    pub sacn_port: Option<u16>,
    /// The inputs listen on every network interface, not only this computer.
    pub lan: bool,
    pub output: DmxOutput,
    /// Where the output goes (an IP address; broadcast is allowed).
    pub output_address: String,
    /// Universes received from a console in the last 3 seconds.
    pub receiving: Vec<u16>,
    /// Universes the game sends.
    pub sending: Vec<u16>,
    /// DMX packets received since the game started.
    pub packets_in: u64,
    pub packets_out: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DmxQuery {
    /// One universe; all of them when missing.
    #[serde(default)]
    pub universe: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct UniverseValues {
    pub universe: u16,
    /// `input` (from a console) or `output` (what the game sends).
    pub direction: String,
    /// 512 values.
    pub channels: Vec<u8>,
    /// Seconds since the last packet (input) or the last change (output).
    pub age: f32,
    /// Who sent it: `artnet 127.0.0.1`, `sacn …`, `inject`, `fixtures`.
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DmxMonitor {
    pub universes: Vec<UniverseValues>,
    /// Which fixture uses which channels: `(universe, first, last, name)`.
    pub patch: Vec<(u16, u16, u16, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DmxConfig {
    /// `0` closes the input; missing leaves it as it is.
    #[serde(default)]
    pub artnet_port: Option<u16>,
    #[serde(default)]
    pub sacn_port: Option<u16>,
    #[serde(default)]
    pub lan: Option<bool>,
    #[serde(default)]
    pub output: Option<DmxOutput>,
    #[serde(default)]
    pub output_address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DmxInject {
    pub universe: u16,
    /// First channel of `values`, 1..512.
    #[serde(default = "first_channel")]
    pub start: u16,
    pub values: Vec<u8>,
}

fn first_channel() -> u16 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProfileRow {
    pub name: String,
    pub kind: String,
    pub channels: Vec<String>,
    /// `built-in` or the Content path of the file.
    pub origin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LaserArm {
    pub armed: bool,
}

/// One point of a laser frame, in the scan field: `x`, `y` in -1..1, colour
/// 0..1. A point with a black colour is blanked (the beam moves, dark).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct LaserPointIn {
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub r: f32,
    #[serde(default)]
    pub g: f32,
    #[serde(default)]
    pub b: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct LaserFrameIn {
    /// The name of the laser entity.
    pub laser: String,
    pub points: Vec<LaserPointIn>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inject_starts_at_channel_one() {
        let inject: DmxInject = serde_json::from_str(r#"{ "universe": 1, "values": [255, 0] }"#).unwrap();
        assert_eq!(inject.start, 1);
        let config: DmxConfig = serde_json::from_str(r#"{ "output": "art_net" }"#).unwrap();
        assert_eq!(config.output, Some(DmxOutput::ArtNet));
        assert_eq!(serde_json::to_value(DeviceKind::LaserZone).unwrap(), "laser_zone");
    }
}
