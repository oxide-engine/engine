//! Outputs of the Live module (`docs/live.md`, "Uscite e modalità
//! spettacolo", "Phase 4 decisions"): extra game windows on monitors and
//! projectors, each with a picture (a camera of the level or a region of a
//! larger canvas), warp and soft-edge blend, Spout sharing, recording to a
//! video file, and show mode.
//!
//! The outputs belong to the project: `Content/live/outputs.ron` holds an
//! [`OutputsFile`]. The game reads and writes it (the editor edits it through
//! these methods), so a calibration made with the mouse on a projector is
//! saved like one typed in the editor.

use serde::{Deserialize, Serialize};

/// Content path of the outputs of a project.
pub const OUTPUTS_FILE: &str = "live/outputs.ron";

pub mod methods {
    /// No parameters. Answers with [`super::OutputsState`].
    pub const STATE: &str = "oxide.live.outputs";
    /// [`super::OutputAdd`] → [`super::OutputsState`]: a new output (or a
    /// copy of one).
    pub const ADD: &str = "oxide.live.outputs.add";
    /// [`super::OutputRef`] → [`super::OutputsState`].
    pub const REMOVE: &str = "oxide.live.outputs.remove";
    /// [`super::OutputSet`] → [`super::OutputsState`]: changes some fields of
    /// an output (a JSON object merged into its [`super::OutputConfig`]).
    pub const SET: &str = "oxide.live.outputs.set";
    /// [`super::OutputsOpen`] → [`super::OutputsState`]: opens or closes the
    /// output windows.
    pub const OPEN: &str = "oxide.live.outputs.open";
    /// [`super::Calibrate`] → [`super::OutputsState`]: shows the warp handles
    /// on one output (mouse and arrow keys on that window), or hides them.
    pub const CALIBRATE: &str = "oxide.live.outputs.calibrate";
    /// [`super::WarpEdit`] → [`super::OutputsState`]: moves a corner or a
    /// grid point, changes the grid, resets the warp.
    pub const WARP: &str = "oxide.live.outputs.warp";
    /// [`super::OutputUndo`] → [`super::OutputsState`]: takes back the last
    /// change of the outputs (or puts it again).
    pub const UNDO: &str = "oxide.live.outputs.undo";
    /// [`super::Record`] → [`super::OutputsState`]: starts or stops recording
    /// the picture of an output to a video file.
    pub const RECORD: &str = "oxide.live.outputs.record";
    /// [`super::OutputScreenshot`] → `{ "path" }`: saves what an output
    /// window shows (after warp and blend) to a PNG, a frame or two later.
    pub const SCREENSHOT: &str = "oxide.live.outputs.screenshot";
    /// [`super::ShowMode`] → [`super::OutputsState`]: show mode on or off.
    pub const SHOW: &str = "oxide.live.show";
    /// No parameters. Answers with `Vec<`[`super::SpoutSender`]`>`: the Spout
    /// senders of this computer (other programs and this game).
    pub const SPOUT_SENDERS: &str = "oxide.live.spout.senders";
}

/// `Content/live/outputs.ron`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct OutputsFile {
    pub outputs: Vec<OutputConfig>,
}

/// One output: a window on a monitor (or none, for Spout and recording only)
/// showing a picture through its warp and blend.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OutputConfig {
    /// Unique in the project; Spout senders and recordings take it too.
    pub name: String,
    pub enabled: bool,
    pub window: OutputWindow,
    pub source: OutputSource,
    /// Size of the picture rendered for a camera, in pixels. Outputs that
    /// show the same camera with the same canvas share one picture and each
    /// takes its [`Self::region`]: two projectors side by side are one wide
    /// canvas cut in two.
    pub canvas: [u32; 2],
    /// The part of the canvas this output shows: x, y, width, height in
    /// 0..1 of the canvas.
    pub region: [f32; 4],
    pub warp: Warp,
    pub blend: Blend,
    /// Multiplies the picture (1 = as rendered).
    pub brightness: f32,
    /// Shares the picture (before warp and blend) with other programs of this
    /// computer as a Spout sender with this name. Empty: not shared.
    pub spout: String,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            name: "Output 1".into(),
            enabled: true,
            window: OutputWindow::default(),
            source: OutputSource::MainCamera,
            canvas: [1920, 1080],
            region: [0.0, 0.0, 1.0, 1.0],
            warp: Warp::default(),
            blend: Blend::default(),
            brightness: 1.0,
            spout: String::new(),
        }
    }
}

/// Where an output appears.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum OutputWindow {
    /// No window: the picture is still made for Spout and recording.
    Off,
    /// Borderless, covering the whole monitor.
    Fullscreen { monitor: MonitorRef },
    /// Borderless, at a rectangle of a monitor (pixels from its top left
    /// corner): a part of a LED processor's input, or two outputs tried side
    /// by side on one screen.
    Window { monitor: MonitorRef, x: i32, y: i32, width: u32, height: u32 },
}

impl Default for OutputWindow {
    fn default() -> Self {
        Self::Window { monitor: MonitorRef::default(), x: 64, y: 64, width: 960, height: 540 }
    }
}

impl OutputWindow {
    pub fn monitor(&self) -> Option<&MonitorRef> {
        match self {
            Self::Off => None,
            Self::Fullscreen { monitor } | Self::Window { monitor, .. } => Some(monitor),
        }
    }
}

/// A monitor: by name when the name is known (it survives a change of the
/// order of the monitors), else by its index in the list of the system
/// (0 = the first one), else (neither given, the default) the primary
/// monitor, whichever it is.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct MonitorRef {
    pub index: Option<u32>,
    pub name: String,
}

impl MonitorRef {
    /// The primary monitor of the computer the show runs on.
    pub fn is_primary(&self) -> bool {
        self.index.is_none() && self.name.trim().is_empty()
    }
}

/// The picture of an output.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputSource {
    /// The camera the level is seen through: the active game camera.
    #[default]
    MainCamera,
    /// A camera of the level by name; when the open level has none with
    /// that name the output shows the main camera.
    Camera { name: String },
    /// A test card with marked corners, to line up projectors.
    TestPattern,
    /// A texture another program shares with Spout (empty: the active
    /// sender).
    Spout { sender: String },
}

/// Four-corner and grid warp.
///
/// The picture is first bent by the grid (control points inside the unit
/// square, smooth Catmull-Rom between them) and then placed by the four
/// corners with a perspective mapping, so the corners fix keystone and the
/// grid follows curved or uneven surfaces.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Warp {
    /// Top left, top right, bottom right, bottom left, in 0..1 of the window
    /// (y down). Values outside 0..1 push the picture past the edge.
    pub corners: [[f32; 2]; 4],
    /// Control points of the grid: columns and rows, at least 2 × 2
    /// (2 × 2 is no grid).
    pub grid: [u32; 2],
    /// Positions of the grid points in the unit square, row by row from the
    /// top left. Empty: the regular lattice.
    pub points: Vec<[f32; 2]>,
}

impl Default for Warp {
    fn default() -> Self {
        Self { corners: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], grid: [2, 2], points: Vec::new() }
    }
}

/// Soft edges where projectors overlap. Each width is a fraction of the
/// output's picture; the ramp is shaped by `curve` and corrected by `gamma`
/// so two overlapping ramps add up to an even brightness on the wall.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Blend {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    /// Gamma of the projector (2.2 for most).
    pub gamma: f32,
    /// Steepness of the ramp: 1 is linear, 2 a smooth S.
    pub curve: f32,
}

impl Default for Blend {
    fn default() -> Self {
        Self { left: 0.0, right: 0.0, top: 0.0, bottom: 0.0, gamma: 2.2, curve: 2.0 }
    }
}

/// Everything about the outputs now.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct OutputsState {
    pub outputs: Vec<OutputRow>,
    pub monitors: Vec<MonitorRow>,
    /// The output windows are open.
    pub open: bool,
    /// Show mode: every enabled output open, no handles, no cursor.
    pub show: bool,
    /// The output whose warp handles are shown.
    pub calibrating: Option<String>,
    pub can_undo: bool,
    pub can_redo: bool,
    /// Where the outputs are saved (Content path), when the project is known.
    pub file: Option<String>,
    /// Where recordings go (absolute path).
    pub recordings: Option<String>,
    /// Why the file could not be read or written.
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct OutputRow {
    pub config: OutputConfig,
    /// Its window is on screen.
    pub open: bool,
    /// Size of the window in pixels.
    pub size: [u32; 2],
    /// The monitor it is on (name), when open.
    pub monitor: Option<String>,
    /// Size of the picture it shows.
    pub picture: [u32; 2],
    /// What the picture comes from now (a camera name, `test pattern`, a
    /// Spout sender).
    pub showing: String,
    pub error: Option<String>,
    /// Frames sent to Spout in the last second.
    pub spout_fps: f32,
    pub recording: Option<RecordingRow>,
    /// The last file recorded from this output.
    pub last_recording: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct RecordingRow {
    pub path: String,
    pub seconds: f32,
    pub frames: u64,
    /// Frames the encoder could not keep up with.
    pub dropped: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct MonitorRow {
    pub index: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: i32,
    pub y: i32,
    pub refresh_hz: f32,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct OutputAdd {
    pub name: Option<String>,
    /// Copy the settings of this output (with a new name and Spout name).
    pub copy_of: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct OutputRef {
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OutputSet {
    pub output: String,
    /// Fields of [`OutputConfig`] to change, e.g. `{"blend": {"right": 0.15}}`
    /// or `{"window": {"fullscreen": {"monitor": {"index": 1}}}}`. Objects are
    /// merged, everything else replaced.
    pub changes: serde_json::Value,
    /// Part of a drag (a number dragged in the editor): the drag and the
    /// change that ends it (`live: false`) make one undo step.
    #[serde(default)]
    pub live: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct OutputsOpen {
    pub open: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Calibrate {
    /// `None`: hide the handles.
    pub output: Option<String>,
}

/// One change of a warp. Exactly one of `corner`, `point`, `grid`, `reset`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct WarpEdit {
    pub output: String,
    /// 0 top left, 1 top right, 2 bottom right, 3 bottom left: moved to
    /// `x, y` (0..1 of the window).
    pub corner: Option<u32>,
    /// Column and row of a grid point: moved to `x, y` (0..1 of the unit
    /// square before the corners).
    pub point: Option<[u32; 2]>,
    pub x: f32,
    pub y: f32,
    /// `x, y` are added to the current position instead.
    pub relative: bool,
    /// New grid size (columns, rows); the bend so far is kept.
    pub grid: Option<[u32; 2]>,
    /// `corners`, `grid` or `all`.
    pub reset: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct OutputUndo {
    pub redo: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Record {
    pub output: String,
    pub record: bool,
    /// File to write (`.mp4`); empty: `Saved/Recordings/<output> <time>.mp4`
    /// in the project.
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct OutputScreenshot {
    pub output: String,
    pub path: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct ShowMode {
    pub show: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct SpoutSender {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// The active sender (what receivers take when no name is given).
    pub active: bool,
    /// Sent by this game.
    pub ours: bool,
}

/// Merges `changes` into `target`: objects key by key (recursively), every
/// other value replaced. Used by [`methods::SET`].
pub fn merge_json(target: &mut serde_json::Value, changes: &serde_json::Value) {
    match (target, changes) {
        (serde_json::Value::Object(target), serde_json::Value::Object(changes)) => {
            for (key, value) in changes {
                match target.get_mut(key) {
                    // An enum given as another variant replaces the whole value.
                    Some(existing) if existing.is_object() && value.is_object() && same_keys_or_struct(existing, value) => merge_json(existing, value),
                    _ => {
                        target.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (target, changes) => *target = changes.clone(),
    }
}

/// An externally tagged enum (`{"fullscreen": {…}}`) changing variant must be
/// replaced, not merged: two one-key objects with different keys.
fn same_keys_or_struct(existing: &serde_json::Value, value: &serde_json::Value) -> bool {
    match (existing.as_object(), value.as_object()) {
        (Some(a), Some(b)) if a.len() == 1 && b.len() == 1 => a.keys().next() == b.keys().next(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_round_trips_through_json() {
        let config = OutputConfig {
            window: OutputWindow::Fullscreen { monitor: MonitorRef { index: Some(1), name: "\\\\.\\DISPLAY2".into() } },
            source: OutputSource::Camera { name: "Wide".into() },
            ..Default::default()
        };
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(serde_json::from_value::<OutputConfig>(value).unwrap(), config);
    }

    #[test]
    fn merge_changes_fields_and_variants() {
        let mut value = serde_json::to_value(OutputConfig::default()).unwrap();
        merge_json(&mut value, &json!({ "blend": { "right": 0.15 }, "brightness": 0.5 }));
        merge_json(&mut value, &json!({ "window": { "fullscreen": { "monitor": { "index": 1, "name": "" } } } }));
        merge_json(&mut value, &json!({ "source": "test_pattern" }));
        let config: OutputConfig = serde_json::from_value(value).unwrap();
        assert_eq!(config.blend.right, 0.15);
        assert_eq!(config.blend.gamma, 2.2);
        assert_eq!(config.brightness, 0.5);
        assert_eq!(config.window, OutputWindow::Fullscreen { monitor: MonitorRef { index: Some(1), name: String::new() } });
        assert_eq!(config.source, OutputSource::TestPattern);
        // Same variant: merged.
        let mut value = serde_json::to_value(&config).unwrap();
        merge_json(&mut value, &json!({ "window": { "fullscreen": { "monitor": { "index": 2 } } } }));
        let config: OutputConfig = serde_json::from_value(value).unwrap();
        assert_eq!(config.window.monitor().unwrap().index, Some(2));
    }
}
