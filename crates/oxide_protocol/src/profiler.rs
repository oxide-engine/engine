//! Profiler: CPU and GPU times, memory and counts of the game, read by the
//! editor's Profiler panel, by the CLI and by the statistics overlay
//! in the viewport. See `docs/profiler.md`.

use serde::{Deserialize, Serialize};

pub mod methods {
    /// No parameters. Replies with [`super::ProfilerSnapshot`]: the latest
    /// state (averages over half a second and maxima).
    pub const SNAPSHOT: &str = "oxide.profiler.snapshot";
    /// Parameters: [`super::HistoryRequest`]. Replies with
    /// [`super::FrameHistory`]: the frames recorded after `since`.
    pub const HISTORY: &str = "oxide.profiler.history";
    /// Parameters: [`super::CaptureRequest`]. Starts capturing the next N
    /// frames, with times per group and per pass.
    pub const CAPTURE: &str = "oxide.profiler.capture";
    /// No parameters. Replies with [`super::CaptureState`].
    pub const CAPTURE_RESULT: &str = "oxide.profiler.capture_result";
    /// Parameters: [`super::SetOverlay`]. Shows or hides the statistics
    /// overlay in the viewport.
    pub const OVERLAY: &str = "oxide.profiler.overlay";
}

/// The statistics overlay in the viewport.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OverlayMode {
    #[default]
    Off,
    /// FPS and frame time only: like `stat fps`. The profiler is not needed.
    Fps,
    /// Frame, game CPU, render CPU, GPU: like `stat unit`.
    Unit,
    /// The same four times as `Unit`, with a graph of the last seconds
    /// that scrolls in real time: like `stat unitgraph`.
    UnitGraph,
    /// The most expensive GPU passes: like `stat gpu`.
    Gpu,
}

impl OverlayMode {
    pub const ALL: [OverlayMode; 5] = [Self::Off, Self::Fps, Self::Unit, Self::UnitGraph, Self::Gpu];

    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fps => "fps",
            Self::Unit => "unit",
            Self::UnitGraph => "unitgraph",
            Self::Gpu => "gpu",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.key().eq_ignore_ascii_case(key))
    }
}

/// A measured time: average over the last half second and maximum.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Timing {
    pub name: String,
    /// Milliseconds, average.
    pub ms: f64,
    /// Milliseconds, the worst frame of the window.
    pub max_ms: f64,
}

/// A GPU pass (span of Bevy's render diagnostics).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PassTiming {
    /// The path of the span (`facet`, `patina_final_gather`,
    /// `main_opaque_pass_3d`…); nested spans have `/`.
    pub name: String,
    /// Time on the GPU, if the GPU has timestamp queries.
    pub gpu_ms: Option<f64>,
    /// Time to record the commands on the CPU.
    pub cpu_ms: Option<f64>,
}

/// Memory of the process and of the GPU.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MemoryStats {
    /// Memory of the process (working set), bytes.
    pub process_bytes: Option<u64>,
    /// Private memory of the process (commit), bytes.
    pub process_private_bytes: Option<u64>,
    /// VRAM allocated by wgpu (sum of the allocations), if the backend reports it.
    pub vram_allocated: Option<u64>,
    /// VRAM reserved (whole blocks, also the free part).
    pub vram_reserved: Option<u64>,
    /// VRAM per group (Facet, Patina, VFX, textures, meshes, other), from the
    /// labels of the allocations; empty if the backend does not report them.
    pub vram_groups: Vec<MemoryGroup>,
    /// Textures loaded (asset images) and their estimate in bytes.
    pub textures: u32,
    pub texture_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct MemoryGroup {
    pub name: String,
    pub bytes: u64,
    pub allocations: u32,
}

/// Counts of the scene and of the renderer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Counts {
    /// Entities of the world (internal ones included).
    pub entities: u64,
    /// Meshes drawn by Bevy (entities with `Mesh3d`).
    pub meshes: u64,
    /// Meshes of Facet (virtual geometry).
    pub facet_meshes: u64,
    /// Clusters that Facet rasterized in the last frame read (software +
    /// hardware, the two passes).
    pub facet_clusters: Option<u64>,
    pub lights: u64,
    pub shadow_casting_lights: u64,
    /// Shadow maps of spot and point lights (six for a point light), and how many of them
    /// were drawn again in the last frame: the others had nothing new in them.
    pub light_shadow_maps: u32,
    pub light_shadow_maps_drawn: u32,
    /// Particle emitters.
    pub particle_effects: u64,
    pub cameras: u64,
    /// Views drawn in the last frame, those of the captures of Patina included.
    pub views: u32,
    /// Command buffers handed to the GPU in the last frame.
    pub command_buffers: u32,
}

/// How an atlas of virtual texture pages is doing, in the last frame.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct VirtualTextureStats {
    /// What it holds: the ground, or the format of the streaming textures.
    pub name: String,
    /// Video memory of the atlas, in bytes: always the same, whatever is seen.
    pub bytes: u64,
    /// Pages it has room for, pages that are there.
    pub pages: u32,
    pub resident: u32,
    /// Pages the frame asked for, and the ones of them that were not there.
    pub wanted: u32,
    pub missing: u32,
    /// Pages drawn or loaded in the frame, and pages that wait to be drawn again because
    /// the ground changed.
    pub updated: u32,
    pub outdated: u32,
    /// Levels given up everywhere because what is seen does not fit: above 0 the picture is
    /// blurred, and the atlas should be larger.
    pub bias: f32,
}

/// The times of the system groups and of the passes, with memory and counts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ProfilerSnapshot {
    /// Number of the last frame recorded.
    pub frame: u64,
    pub fps: Option<f64>,
    /// Milliseconds, average.
    pub frame_ms: Option<f64>,
    /// CPU time of the game per schedule (First, PreUpdate, Update,
    /// PostUpdate…), in the order they run.
    pub cpu_main: Vec<Timing>,
    /// CPU time of the render world per phase (prepare, queue, render…).
    pub cpu_render: Vec<Timing>,
    /// What the AI takes of the game thread (queries, senses); empty without agents.
    #[serde(default)]
    pub cpu_ai: Vec<Timing>,
    /// GPU passes, the most expensive first.
    pub gpu: Vec<PassTiming>,
    /// Sum of the top-level GPU passes, ms.
    pub gpu_total_ms: Option<f64>,
    /// The whole frame on the GPU, from its first command to its last, ms:
    /// more than the sum of the passes.
    pub gpu_frame_ms: Option<f64>,
    /// The GPU supports timestamp queries: without them, `gpu_ms` stays empty.
    pub gpu_timestamps: bool,
    pub memory: MemoryStats,
    pub counts: Counts,
    /// The atlases of the virtual textures that are in use.
    pub virtual_textures: Vec<VirtualTextureStats>,
    pub overlay: OverlayMode,
    /// The game is built with Tracy (feature `oxide_runtime/tracy`).
    pub tracy: bool,
}

/// A frame of the history: enough for the panel's chart.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct FrameSample {
    pub frame: u64,
    /// Duration of the frame, ms.
    pub frame_ms: f32,
    /// Game CPU (the schedules of the main world), ms.
    pub game_ms: f32,
    /// CPU of the render world, ms.
    pub render_ms: f32,
    /// GPU (the whole frame), ms; 0 if not measured.
    pub gpu_ms: f32,
    pub views: u32,
    pub command_buffers: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct HistoryRequest {
    /// Only the frames with a number greater than this (0 = the whole history).
    #[serde(default)]
    pub since: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FrameHistory {
    pub frames: Vec<FrameSample>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct CaptureRequest {
    pub frames: u32,
}

/// A captured frame: the history plus the times per group and per pass.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct CapturedFrame {
    pub sample: FrameSample,
    /// Names in [`CaptureState::cpu_columns`], same order.
    pub cpu: Vec<f32>,
    /// Names in [`CaptureState::gpu_columns`], same order; NaN if the
    /// pass was not there in that frame.
    pub gpu: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct CaptureState {
    /// Frames requested (0 = no capture).
    pub requested: u32,
    pub frames: Vec<CapturedFrame>,
    pub cpu_columns: Vec<String>,
    pub gpu_columns: Vec<String>,
}

impl CaptureState {
    pub fn done(&self) -> bool {
        self.requested > 0 && self.frames.len() >= self.requested as usize
    }

    /// The capture as CSV: one row per frame, one column per time (ms).
    pub fn to_csv(&self) -> String {
        let mut out = String::from("frame,frame_ms,game_cpu_ms,render_cpu_ms,gpu_ms,views,command_buffers");
        for name in &self.cpu_columns {
            out.push_str(&format!(",{}", csv_field(&format!("cpu:{name}"))));
        }
        for name in &self.gpu_columns {
            out.push_str(&format!(",{}", csv_field(&format!("gpu:{name}"))));
        }
        out.push('\n');
        for frame in &self.frames {
            let s = frame.sample;
            out.push_str(&format!("{},{:.4},{:.4},{:.4},{:.4},{},{}", s.frame, s.frame_ms, s.game_ms, s.render_ms, s.gpu_ms, s.views, s.command_buffers));
            for value in frame.cpu.iter().chain(&frame.gpu) {
                if value.is_finite() {
                    out.push_str(&format!(",{value:.4}"));
                } else {
                    out.push(',');
                }
            }
            out.push('\n');
        }
        out
    }
}

fn csv_field(name: &str) -> String {
    if name.contains([',', '"', '\n']) { format!("\"{}\"", name.replace('"', "\"\"")) } else { name.to_owned() }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
pub struct SetOverlay {
    pub mode: OverlayMode,
    /// Where the values go.
    #[serde(default)]
    pub corner: Corner,
    /// Where the graph of `unitgraph` goes; `None` under the values.
    #[serde(default)]
    pub graph_corner: Option<Corner>,
}

/// A corner of the viewport, for the statistics overlay.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    #[default]
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Self::TopLeft, Self::TopRight, Self::BottomLeft, Self::BottomRight];

    pub fn key(self) -> &'static str {
        match self {
            Self::TopLeft => "top_left",
            Self::TopRight => "top_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomRight => "bottom_right",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TopLeft => "Top Left",
            Self::TopRight => "Top Right",
            Self::BottomLeft => "Bottom Left",
            Self::BottomRight => "Bottom Right",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|corner| corner.key().eq_ignore_ascii_case(key))
    }

    pub fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }

    pub fn is_left(self) -> bool {
        matches!(self, Self::TopLeft | Self::BottomLeft)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_to_csv_has_one_row_per_frame() {
        let state = CaptureState {
            requested: 2,
            cpu_columns: vec!["Update".into()],
            gpu_columns: vec!["facet".into(), "a,b".into()],
            frames: vec![
                CapturedFrame {
                    sample: FrameSample { frame: 7, frame_ms: 16.5, game_ms: 2.0, render_ms: 3.0, gpu_ms: 8.0, views: 2, command_buffers: 90 },
                    cpu: vec![1.5],
                    gpu: vec![4.0, f32::NAN],
                },
                CapturedFrame { sample: FrameSample { frame: 8, ..Default::default() }, cpu: vec![1.0], gpu: vec![3.0, 1.0] },
            ],
        };
        assert!(state.done());
        let csv = state.to_csv();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "frame,frame_ms,game_cpu_ms,render_cpu_ms,gpu_ms,views,command_buffers,cpu:Update,gpu:facet,\"gpu:a,b\"");
        assert_eq!(lines[1], "7,16.5000,2.0000,3.0000,8.0000,2,90,1.5000,4.0000,");
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn overlay_mode_keys_round_trip() {
        for mode in OverlayMode::ALL {
            assert_eq!(OverlayMode::parse(mode.key()), Some(mode));
        }
        assert_eq!(serde_json::to_value(OverlayMode::Gpu).unwrap(), serde_json::json!("gpu"));
    }
}
