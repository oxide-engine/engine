//! Fixture profiles: which DMX channel does what.
//!
//! A profile is a small RON file of our own in the Content,
//! `live/fixtures/<name>.ron`, next to the built-in profiles below:
//!
//! ```ron
//! (
//!     name: "Club Spot",
//!     kind: Spot,
//!     channels: ["pan", "pan_fine", "tilt", "tilt_fine", "dimmer", "strobe", "red", "green", "blue", "gobo", "zoom"],
//!     pan_range: 540.0,
//!     tilt_range: 270.0,
//!     zoom: (8.0, 30.0),
//!     gobos: 7,
//! )
//! ```
//!
//! Channel names: `dimmer`, `pan`, `pan_fine`, `tilt`, `tilt_fine`, `red`,
//! `green`, `blue`, `white`, `cyan`, `magenta`, `yellow`, `gobo`, `zoom`,
//! `strobe`, `none` (a channel the simulation ignores). An LED bar lists the
//! channels of one cell in `cell_channels` and how many cells it has in
//! `cells`; they follow the `channels` of the head.
//!
//! GDTF import is left for later (`docs/live.md`, "Decisioni della fase 3").

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FixtureKind {
    /// Moving head with a narrow beam.
    #[default]
    Spot,
    /// Wide beam (moving wash or PAR).
    Wash,
    /// A row of LED cells.
    Bar,
    /// A plain dimmer channel (a conventional light).
    Dimmer,
}

impl FixtureKind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Spot => "spot",
            Self::Wash => "wash",
            Self::Bar => "bar",
            Self::Dimmer => "dimmer",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FixtureProfile {
    pub name: String,
    #[serde(default)]
    pub kind: FixtureKind,
    pub channels: Vec<String>,
    #[serde(default)]
    pub cell_channels: Vec<String>,
    #[serde(default = "one")]
    pub cells: u16,
    /// Degrees of the whole pan and tilt range (DMX 0..max).
    #[serde(default = "pan_range")]
    pub pan_range: f32,
    #[serde(default = "tilt_range")]
    pub tilt_range: f32,
    /// Beam angle in degrees at zoom 0 and 255.
    #[serde(default = "zoom")]
    pub zoom: (f32, f32),
    /// Gobos on the wheel besides the open slot.
    #[serde(default)]
    pub gobos: u8,
    /// Highest strobe rate, flashes per second.
    #[serde(default = "strobe")]
    pub strobe_max: f32,
}

fn one() -> u16 {
    1
}
fn pan_range() -> f32 {
    540.0
}
fn tilt_range() -> f32 {
    270.0
}
fn zoom() -> (f32, f32) {
    (12.0, 30.0)
}
fn strobe() -> f32 {
    20.0
}

/// What a fixture does in one frame, in the units of the simulation.
#[derive(Clone, Debug, PartialEq)]
pub struct Attributes {
    /// 0..1.
    pub dimmer: f32,
    /// Linear RGB, 0..1.
    pub color: [f32; 3],
    /// Degrees from the centre of the range.
    pub pan: f32,
    pub tilt: f32,
    /// Beam angle in degrees.
    pub zoom: f32,
    pub gobo: u8,
    /// Flashes per second (0 = open).
    pub strobe: f32,
    /// Colours of the cells of an LED bar (empty for one-cell fixtures).
    pub cells: Vec<[f32; 3]>,
}

impl Default for Attributes {
    fn default() -> Self {
        Self { dimmer: 0.0, color: [1.0; 3], pan: 0.0, tilt: 0.0, zoom: 20.0, gobo: 0, strobe: 0.0, cells: Vec::new() }
    }
}

/// Every attribute a channel can carry, for validation and the docs.
pub const CHANNEL_NAMES: &[&str] =
    &["dimmer", "pan", "pan_fine", "tilt", "tilt_fine", "red", "green", "blue", "white", "cyan", "magenta", "yellow", "gobo", "zoom", "strobe", "none"];

/// Strobe: 0..9 is open, 10..255 goes from 1 flash a second to the maximum.
const STROBE_FIRST: u8 = 10;

impl FixtureProfile {
    /// How many DMX channels the fixture takes.
    pub fn footprint(&self) -> u16 {
        self.channels.len() as u16 + self.cell_channels.len() as u16 * if self.cell_channels.is_empty() { 0 } else { self.cells }
    }

    pub fn has(&self, channel: &str) -> bool {
        self.channels.iter().chain(&self.cell_channels).any(|c| c == channel)
    }

    /// Problems of a profile read from a file.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("the profile has no name".into());
        }
        for channel in self.channels.iter().chain(&self.cell_channels) {
            if !CHANNEL_NAMES.contains(&channel.as_str()) {
                return Err(format!("unknown channel {channel:?} (known: {})", CHANNEL_NAMES.join(", ")));
            }
        }
        if self.footprint() == 0 || self.footprint() > 512 {
            return Err(format!("{} channels: a profile takes 1..512", self.footprint()));
        }
        Ok(())
    }

    /// Reads the attributes from the channels of a universe, starting at
    /// `address` (1-based). `get(channel)` returns 0 outside the universe.
    pub fn decode(&self, get: impl Fn(usize) -> u8, address: usize, defaults: &Attributes) -> Attributes {
        let mut out = defaults.clone();
        let value = |channel: &str, list: &[String], base: usize| -> Option<u8> { list.iter().position(|c| c == channel).map(|i| get(base + i)) };
        let base = address;
        let unit = |v: u8| f32::from(v) / 255.0;
        if let Some(v) = value("dimmer", &self.channels, base) {
            out.dimmer = unit(v);
        } else if self.kind != FixtureKind::Dimmer {
            // Without a dimmer channel the colour channels set the level.
            out.dimmer = 1.0;
        }
        let wide = |coarse: &str, fine: &str| -> Option<f32> {
            let coarse = value(coarse, &self.channels, base)?;
            let fine = value(fine, &self.channels, base).unwrap_or(0);
            Some(f32::from(u16::from(coarse) << 8 | u16::from(fine)) / 65535.0)
        };
        if let Some(pan) = wide("pan", "pan_fine") {
            out.pan = (pan - 0.5) * self.pan_range;
        }
        if let Some(tilt) = wide("tilt", "tilt_fine") {
            out.tilt = (tilt - 0.5) * self.tilt_range;
        }
        let color_of = |list: &[String], base: usize, current: [f32; 3]| -> [f32; 3] {
            let read = |c: &str| value(c, list, base).map(unit);
            let (r, g, b, w) = (read("red"), read("green"), read("blue"), read("white"));
            let (c, m, y) = (read("cyan"), read("magenta"), read("yellow"));
            if r.is_some() || g.is_some() || b.is_some() || w.is_some() {
                let w = w.unwrap_or(0.0);
                [(r.unwrap_or(0.0) + w).min(1.0), (g.unwrap_or(0.0) + w).min(1.0), (b.unwrap_or(0.0) + w).min(1.0)]
            } else if c.is_some() || m.is_some() || y.is_some() {
                [1.0 - c.unwrap_or(0.0), 1.0 - m.unwrap_or(0.0), 1.0 - y.unwrap_or(0.0)]
            } else {
                current
            }
        };
        out.color = color_of(&self.channels, base, out.color);
        if let Some(v) = value("gobo", &self.channels, base) {
            out.gobo = ((usize::from(v) * (usize::from(self.gobos) + 1)) / 256) as u8;
        }
        if let Some(v) = value("zoom", &self.channels, base) {
            out.zoom = self.zoom.0 + (self.zoom.1 - self.zoom.0) * unit(v);
        }
        if let Some(v) = value("strobe", &self.channels, base) {
            out.strobe = if v < STROBE_FIRST { 0.0 } else { 1.0 + (self.strobe_max - 1.0) * f32::from(v - STROBE_FIRST) / f32::from(255 - STROBE_FIRST) };
        }
        if !self.cell_channels.is_empty() {
            let first = base + self.channels.len();
            out.cells = (0..usize::from(self.cells)).map(|cell| color_of(&self.cell_channels, first + cell * self.cell_channels.len(), [0.0; 3])).collect();
        }
        out
    }

    /// The channel values for the attributes: `(channel offset from the
    /// address, value)`.
    pub fn encode(&self, attributes: &Attributes) -> Vec<u8> {
        let mut out = vec![0u8; usize::from(self.footprint())];
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let wide = |v: f32| (v.clamp(0.0, 1.0) * 65535.0).round() as u16;
        let pan = wide(attributes.pan / self.pan_range + 0.5);
        let tilt = wide(attributes.tilt / self.tilt_range + 0.5);
        let color_values = |list: &[String], color: [f32; 3], out: &mut [u8]| {
            let white = if list.iter().any(|c| c == "white") && !list.iter().any(|c| c == "red") { color.iter().copied().fold(0.0, f32::min) } else { 0.0 };
            for (i, channel) in list.iter().enumerate() {
                let value = match channel.as_str() {
                    "red" => byte(color[0]),
                    "green" => byte(color[1]),
                    "blue" => byte(color[2]),
                    "white" => byte(white),
                    "cyan" => byte(1.0 - color[0]),
                    "magenta" => byte(1.0 - color[1]),
                    "yellow" => byte(1.0 - color[2]),
                    _ => continue,
                };
                out[i] = value;
            }
        };
        let head = self.channels.len();
        color_values(&self.channels, attributes.color, &mut out[..head]);
        for (i, channel) in self.channels.iter().enumerate() {
            out[i] = match channel.as_str() {
                "dimmer" => byte(attributes.dimmer),
                "pan" => (pan >> 8) as u8,
                "pan_fine" => (pan & 0xff) as u8,
                "tilt" => (tilt >> 8) as u8,
                "tilt_fine" => (tilt & 0xff) as u8,
                "gobo" => {
                    let slots = usize::from(self.gobos) + 1;
                    // The middle of the slot.
                    ((usize::from(attributes.gobo.min(self.gobos)) * 256 + 128) / slots).min(255) as u8
                }
                "zoom" => {
                    let span = self.zoom.1 - self.zoom.0;
                    byte(if span.abs() < 1e-3 { 0.0 } else { (attributes.zoom - self.zoom.0) / span })
                }
                "strobe" => {
                    if attributes.strobe <= 0.0 {
                        0
                    } else {
                        let t = ((attributes.strobe - 1.0) / (self.strobe_max - 1.0).max(1e-3)).clamp(0.0, 1.0);
                        STROBE_FIRST + (t * f32::from(255 - STROBE_FIRST)).round() as u8
                    }
                }
                _ => out[i],
            };
        }
        if !self.cell_channels.is_empty() {
            let width = self.cell_channels.len();
            for cell in 0..usize::from(self.cells) {
                let color = attributes.cells.get(cell).copied().unwrap_or(attributes.color);
                let start = head + cell * width;
                color_values(&self.cell_channels, color, &mut out[start..start + width]);
            }
        }
        out
    }
}

/// The profiles every project has.
pub fn built_in() -> Vec<FixtureProfile> {
    let names = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    vec![
        FixtureProfile {
            name: "Generic Dimmer".into(),
            kind: FixtureKind::Dimmer,
            channels: names(&["dimmer"]),
            cell_channels: Vec::new(),
            cells: 1,
            pan_range: pan_range(),
            tilt_range: tilt_range(),
            zoom: (35.0, 35.0),
            gobos: 0,
            strobe_max: strobe(),
        },
        FixtureProfile {
            name: "RGB Par".into(),
            kind: FixtureKind::Wash,
            channels: names(&["dimmer", "red", "green", "blue", "strobe"]),
            cell_channels: Vec::new(),
            cells: 1,
            pan_range: pan_range(),
            tilt_range: tilt_range(),
            zoom: (25.0, 25.0),
            gobos: 0,
            strobe_max: strobe(),
        },
        FixtureProfile {
            name: "Moving Spot".into(),
            kind: FixtureKind::Spot,
            channels: names(&["pan", "pan_fine", "tilt", "tilt_fine", "dimmer", "strobe", "cyan", "magenta", "yellow", "gobo", "zoom"]),
            cell_channels: Vec::new(),
            cells: 1,
            pan_range: 540.0,
            tilt_range: 270.0,
            zoom: (6.0, 24.0),
            gobos: 7,
            strobe_max: 20.0,
        },
        FixtureProfile {
            name: "Moving Wash".into(),
            kind: FixtureKind::Wash,
            channels: names(&["pan", "pan_fine", "tilt", "tilt_fine", "dimmer", "strobe", "red", "green", "blue", "white", "zoom"]),
            cell_channels: Vec::new(),
            cells: 1,
            pan_range: 540.0,
            tilt_range: 270.0,
            zoom: (10.0, 50.0),
            gobos: 0,
            strobe_max: 20.0,
        },
        FixtureProfile {
            name: "LED Bar 8".into(),
            kind: FixtureKind::Bar,
            channels: names(&["dimmer", "strobe"]),
            cell_channels: names(&["red", "green", "blue"]),
            cells: 8,
            pan_range: pan_range(),
            tilt_range: tilt_range(),
            zoom: (20.0, 20.0),
            gobos: 0,
            strobe_max: 20.0,
        },
    ]
}

/// Where the project's own profiles are, inside the Content.
pub const PROFILES_DIR: &str = "live/fixtures";

/// The built-in profiles and those of the project (a project profile with
/// the name of a built-in one replaces it). Errors name the file.
pub fn load(content: Option<&Path>) -> (Vec<(FixtureProfile, String)>, Vec<String>) {
    let mut profiles: Vec<(FixtureProfile, String)> = built_in().into_iter().map(|p| (p, "built-in".to_owned())).collect();
    let mut errors = Vec::new();
    let Some(dir) = content.map(|c| c.join(PROFILES_DIR)) else { return (profiles, errors) };
    let Ok(entries) = std::fs::read_dir(&dir) else { return (profiles, errors) };
    let mut files: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ron"))).collect();
    files.sort();
    for path in files {
        let origin = format!("{PROFILES_DIR}/{}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let parsed = std::fs::read_to_string(&path)
            .map_err(|err| err.to_string())
            .and_then(|text| ron::from_str::<FixtureProfile>(&text).map_err(|err| err.to_string()))
            .and_then(|profile| profile.validate().map(|_| profile));
        match parsed {
            Ok(profile) => {
                profiles.retain(|(p, _)| !p.name.eq_ignore_ascii_case(&profile.name));
                profiles.push((profile, origin));
            }
            Err(err) => errors.push(format!("{origin}: {err}")),
        }
    }
    (profiles, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str) -> FixtureProfile {
        built_in().into_iter().find(|p| p.name == name).unwrap()
    }

    #[test]
    fn built_ins_are_valid() {
        for profile in built_in() {
            profile.validate().unwrap();
        }
        assert_eq!(profile("Moving Spot").footprint(), 11);
        assert_eq!(profile("LED Bar 8").footprint(), 2 + 8 * 3);
    }

    #[test]
    fn encode_then_decode_gives_the_same_look() {
        for name in ["Moving Spot", "Moving Wash", "RGB Par", "LED Bar 8"] {
            let profile = profile(name);
            let look = Attributes {
                dimmer: 0.8,
                color: [1.0, 0.5, 0.0],
                pan: if profile.has("pan") { 90.0 } else { 0.0 },
                tilt: if profile.has("tilt") { -45.0 } else { 0.0 },
                zoom: profile.zoom.0,
                gobo: if profile.gobos > 0 { 3 } else { 0 },
                strobe: if profile.has("strobe") { 10.0 } else { 0.0 },
                cells: Vec::new(),
            };
            let values = profile.encode(&look);
            let back = profile.decode(|ch| values.get(ch - 1).copied().unwrap_or(0), 1, &Attributes::default());
            assert!((back.dimmer - 0.8).abs() < 0.01, "{name}: dimmer {back:?}");
            assert!((back.pan - look.pan).abs() < 0.05, "{name}: pan {back:?}");
            assert!((back.tilt - look.tilt).abs() < 0.05, "{name}: tilt {back:?}");
            assert_eq!(back.gobo, look.gobo, "{name}");
            assert!((back.strobe - look.strobe).abs() < 0.2, "{name}: strobe {back:?}");
            if profile.cell_channels.is_empty() {
                for i in 0..3 {
                    assert!((back.color[i] - look.color[i]).abs() < 0.01, "{name}: colour {back:?}");
                }
            } else {
                assert_eq!(back.cells.len(), 8);
                assert!((back.cells[7][1] - 0.5).abs() < 0.01);
            }
        }
    }

    #[test]
    fn dmx_values_map_to_degrees() {
        let spot = profile("Moving Spot");
        // Pan full: +270°, tilt centre, dimmer half, CMY all zero = white.
        let channels = [255u8, 255, 128, 0, 128, 0, 0, 0, 0, 0, 255];
        let look = spot.decode(|ch| channels.get(ch - 1).copied().unwrap_or(0), 1, &Attributes::default());
        assert!((look.pan - 270.0).abs() < 0.01);
        assert!(look.tilt.abs() < 1.0);
        assert!((look.dimmer - 0.502).abs() < 0.01);
        assert_eq!(look.color, [1.0, 1.0, 1.0]);
        assert_eq!(look.zoom, 24.0);
        assert_eq!(look.strobe, 0.0);
    }

    #[test]
    fn profile_files_load_and_report_errors() {
        let dir = std::env::temp_dir().join(format!("oxide-live-profiles-{}", std::process::id()));
        let fixtures = dir.join(PROFILES_DIR);
        std::fs::create_dir_all(&fixtures).unwrap();
        std::fs::write(fixtures.join("good.ron"), r#"(name: "Club Spot", kind: Spot, channels: ["dimmer", "pan", "tilt"])"#).unwrap();
        std::fs::write(fixtures.join("bad.ron"), r#"(name: "Bad", channels: ["laser"])"#).unwrap();
        let (profiles, errors) = load(Some(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(profiles.iter().any(|(p, origin)| p.name == "Club Spot" && origin == "live/fixtures/good.ron"));
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("bad.ron") && errors[0].contains("laser"));
    }
}
