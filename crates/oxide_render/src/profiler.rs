//! Profiler, renderer side: GPU times per pass, CPU times of the render
//! world, GPU memory and Facet counters.
//!
//! The GPU times come from Bevy's render diagnostics
//! (`RenderDiagnosticsPlugin`): each pass that opens a span
//! (`diagnostics.pass_span` / `time_span`) has a timestamp query before and
//! after. Bevy registers them for its passes (shadow, opaque, transparent,
//! post-processing…); Facet, Patina and VFX open their own. Here they are collected in
//! [`GpuTimings`], in the main world, which `oxide_runtime` exposes via BRP
//! (`oxide.profiler.*`) to the editor.
//!
//! The render world runs a frame behind the main one and on another
//! thread: its measurements go through [`RenderProfileShared`], a copy per
//! world of the same `Arc`.

use std::sync::{Arc, Mutex};
use oxide_platform::time::{Duration, Instant};

use bevy::diagnostic::{Diagnostic, DiagnosticPath, Diagnostics, DiagnosticsStore, RegisterDiagnostic};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::renderer::RenderDevice;
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};
use oxide_protocol::profiler::{MemoryGroup, PassTiming};

use crate::gpu_frame::GpuFrameShared;

/// Turns on the timestamp queries of the passes (just once, whoever
/// calls it). With `log`, also prints the diagnostics to the log once a
/// second (`--oxide-timing`).
pub fn enable_gpu_timings(app: &mut App, log: bool) {
    if !app.is_plugin_added::<bevy::render::diagnostic::RenderDiagnosticsPlugin>() {
        app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
    }
    if log && !app.is_plugin_added::<bevy::diagnostic::LogDiagnosticsPlugin>() {
        app.add_plugins(bevy::diagnostic::LogDiagnosticsPlugin::default());
    }
}

/// The whole frame on the GPU, the command buffers and the views, among the
/// diagnostics (`--oxide-timing` prints them).
const GPU_FRAME: DiagnosticPath = DiagnosticPath::const_new("gpu_frame");
const COMMAND_BUFFERS: DiagnosticPath = DiagnosticPath::const_new("command_buffers");
const VIEWS: DiagnosticPath = DiagnosticPath::const_new("views");

/// The measured phases of the render world, in order.
pub const RENDER_PHASES: [&str; 5] = ["Extract commands & views", "Queue", "Prepare", "Render graph", "Cleanup"];

/// The measurements of the render world, read from the main world.
#[derive(Debug, Clone, Default)]
pub struct RenderProfileData {
    /// Milliseconds of each phase of [`RENDER_PHASES`] in the last frame.
    pub phases: [f32; 5],
    /// Frames of the render world measured (grows on every frame).
    pub frames: u64,
    pub vram_allocated: Option<u64>,
    pub vram_reserved: Option<u64>,
    pub vram_groups: Vec<MemoryGroup>,
    pub textures: u32,
    pub texture_bytes: u64,
    pub facet_clusters: Option<u64>,
    pub gpu_timestamps: bool,
}

#[derive(Resource, Clone, Default)]
pub struct RenderProfileShared(pub Arc<Mutex<RenderProfileData>>);

impl RenderProfileShared {
    pub fn read(&self) -> RenderProfileData {
        self.0.lock().map(|data| data.clone()).unwrap_or_default()
    }
}

/// The times of the GPU passes, in the main world: the last value and the
/// average of Bevy's diagnostics.
#[derive(Resource, Debug, Clone, Default)]
pub struct GpuTimings {
    /// From the most expensive (GPU, otherwise CPU).
    pub passes: Vec<PassTiming>,
    /// The same passes with the value of the last frame (for the capture).
    pub last: Vec<PassTiming>,
    /// Sum of the top-level passes (average), ms.
    pub total_ms: Option<f64>,
    /// Sum of the top-level passes in the last frame, ms.
    pub last_total_ms: Option<f64>,
    /// The whole frame, from its first command to its last (average), ms.
    pub frame_ms: Option<f64>,
    /// The same in the last frame read, ms.
    pub last_frame_ms: Option<f64>,
    pub command_buffers: u32,
    /// Cameras drawn, those of the captures of Patina included.
    pub views: u32,
}

/// Collects GPU times, render phases, memory and counters. `oxide_runtime`
/// adds it when the game runs in the editor or with `--oxide-profiler`.
pub struct RenderProfilerPlugin;

impl Plugin for RenderProfilerPlugin {
    fn build(&self, app: &mut App) {
        // Without a renderer (tests, server) there is nothing to measure.
        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        enable_gpu_timings(app, std::env::args().any(|arg| arg == "--oxide-timing"));
        app.add_plugins((crate::gpu_frame::plugin, crate::profiler_views::plugin))
            .register_diagnostic(Diagnostic::new(GPU_FRAME).with_suffix("ms"))
            .register_diagnostic(Diagnostic::new(COMMAND_BUFFERS))
            .register_diagnostic(Diagnostic::new(VIEWS));
        let shared = RenderProfileShared::default();
        app.insert_resource(shared.clone())
            .init_resource::<GpuTimings>()
            .add_systems(Last, collect_gpu_timings);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .insert_resource(shared)
            .init_resource::<RenderClock>()
            .add_systems(
                Render,
                (
                    mark::<0>.before(RenderSystems::ExtractCommands),
                    mark::<1>.after(RenderSystems::PrepareViews).before(RenderSystems::Queue),
                    mark::<2>.after(RenderSystems::Queue).before(RenderSystems::PhaseSort),
                    mark::<3>.after(RenderSystems::Prepare).after(RenderSystems::PhaseSort).before(RenderSystems::Render),
                    mark::<4>.after(RenderSystems::Render).before(RenderSystems::Cleanup),
                    (mark::<5>, publish).chain().after(RenderSystems::PostCleanup),
                ),
            );
    }
}

/// The instants at the boundaries of the phases of the render frame in progress.
#[derive(Resource, Default)]
struct RenderClock {
    marks: [Option<Instant>; 6],
    /// Last reading of the VRAM (wgpu's report lists every allocation:
    /// once a second is enough).
    last_memory: Option<Instant>,
}

fn mark<const I: usize>(mut clock: ResMut<RenderClock>) {
    clock.marks[I] = Some(Instant::now());
}

fn publish(
    mut clock: ResMut<RenderClock>,
    shared: Res<RenderProfileShared>,
    device: Res<RenderDevice>,
    images: Option<Res<RenderAssets<GpuImage>>>,
    facet: Option<Res<crate::facet::FacetCounters>>,
) {
    let marks = std::mem::take(&mut clock.marks);
    let mut phases = [0.0f32; 5];
    for (i, phase) in phases.iter_mut().enumerate() {
        if let (Some(start), Some(end)) = (marks[i], marks[i + 1]) {
            *phase = end.saturating_duration_since(start).as_secs_f32() * 1000.0;
        }
    }
    let read_memory = clock.last_memory.is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
    let memory = read_memory.then(|| {
        clock.last_memory = Some(Instant::now());
        let report = device.wgpu_device().generate_allocator_report();
        let (textures, texture_bytes) = images.as_deref().map(texture_memory).unwrap_or_default();
        (report, textures, texture_bytes)
    });
    let Ok(mut data) = shared.0.lock() else { return };
    data.phases = phases;
    data.frames += 1;
    data.gpu_timestamps = device.features().contains(bevy::render::render_resource::WgpuFeatures::TIMESTAMP_QUERY);
    data.facet_clusters = facet.map(|c| u64::from(c.software[0] + c.software[1] + c.hardware[0] + c.hardware[1]));
    if let Some((report, textures, texture_bytes)) = memory {
        data.textures = textures;
        data.texture_bytes = texture_bytes;
        match report {
            Some(report) => {
                data.vram_allocated = Some(report.total_allocated_bytes);
                data.vram_reserved = Some(report.total_reserved_bytes);
                data.vram_groups = group_allocations(report.allocations.iter().map(|a| (a.name.as_str(), a.size)));
            }
            None => {
                data.vram_allocated = None;
                data.vram_reserved = None;
                data.vram_groups.clear();
            }
        }
    }
}

/// Estimated bytes of the loaded images (Bevy assets and render targets):
/// sizes, format, mips and layers.
fn texture_memory(images: &RenderAssets<GpuImage>) -> (u32, u64) {
    let mut count = 0u32;
    let mut bytes = 0u64;
    for (_, image) in images.iter() {
        count += 1;
        bytes += texture_bytes(&image.texture_descriptor);
    }
    (count, bytes)
}

fn texture_bytes(descriptor: &bevy::render::render_resource::TextureDescriptor<'static>) -> u64 {
    let format = descriptor.format;
    let (block_w, block_h) = format.block_dimensions();
    let block_bytes = u64::from(format.block_copy_size(None).unwrap_or(4));
    let layers = u64::from(descriptor.size.depth_or_array_layers.max(1));
    let samples = u64::from(descriptor.sample_count.max(1));
    let mut total = 0u64;
    for mip in 0..descriptor.mip_level_count.max(1) {
        let w = (descriptor.size.width >> mip).max(1);
        let h = (descriptor.size.height >> mip).max(1);
        total += u64::from(w.div_ceil(block_w)) * u64::from(h.div_ceil(block_h)) * block_bytes;
    }
    total * layers * samples
}

/// The group of an allocation from its label: Oxide's subsystems
/// give names with their prefix (`facet_…`, `patina_…`, `particle…`).
pub fn allocation_group(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| lower.starts_with(p));
    if starts(&["facet"]) {
        "Facet"
    } else if starts(&["patina", "surface_cache", "radiance_cache", "sdf"]) {
        "Patina"
    } else if starts(&["particle", "vfx"]) {
        "VFX"
    } else if lower.contains("mesh") || lower.contains("vertex") || lower.contains("index") || lower.contains("slab") {
        "Meshes"
    } else if lower.contains("shadow") {
        "Shadows"
    } else if lower.contains("texture") || lower.contains("image") || lower.contains("view_target") || lower.contains("prepass") {
        "Textures & targets"
    } else if lower.contains("uniform") || lower.contains("storage") || lower.contains("buffer") || lower.contains("instance") {
        "Buffers"
    } else if lower.is_empty() {
        "Unlabeled"
    } else {
        "Other"
    }
}

/// The allocations summed per group, from the largest group.
pub fn group_allocations<'a>(allocations: impl Iterator<Item = (&'a str, u64)>) -> Vec<MemoryGroup> {
    let mut groups: Vec<MemoryGroup> = Vec::new();
    for (name, size) in allocations {
        let group = allocation_group(name);
        match groups.iter_mut().find(|g| g.name == group) {
            Some(existing) => {
                existing.bytes += size;
                existing.allocations += 1;
            }
            None => groups.push(MemoryGroup { name: group.to_owned(), bytes: size, allocations: 1 }),
        }
    }
    groups.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    groups
}

/// How often the list of the passes is made again: it goes through the history of each one, and
/// at every frame that was a millisecond of what it measures.
const PASSES_EVERY: Duration = Duration::from_millis(100);

/// The passes from the diagnostics: `render/<span…>/elapsed_gpu` and `elapsed_cpu`.
fn collect_gpu_timings(
    store: Res<DiagnosticsStore>,
    whole: Res<GpuFrameShared>,
    mut diagnostics: Diagnostics,
    mut timings: ResMut<GpuTimings>,
    mut listed: Local<Option<Instant>>,
) {
    let frame = whole.read();
    if let Some(ms) = frame.ms {
        diagnostics.add_measurement(&GPU_FRAME, || f64::from(ms));
    }
    diagnostics.add_measurement(&COMMAND_BUFFERS, || f64::from(frame.command_buffers));
    diagnostics.add_measurement(&VIEWS, || f64::from(frame.views));
    timings.frame_ms = store.get(&GPU_FRAME).and_then(Diagnostic::average);
    timings.last_frame_ms = frame.ms.map(f64::from);
    timings.command_buffers = frame.command_buffers;
    timings.views = frame.views;
    if listed.is_some_and(|at| at.elapsed() < PASSES_EVERY) {
        return;
    }
    *listed = Some(Instant::now());
    let mut average: Vec<PassTiming> = Vec::new();
    let mut last: Vec<PassTiming> = Vec::new();
    let mut frames: Vec<Instant> = store
        .iter()
        .filter(|diagnostic| diagnostic.path().as_str().starts_with("render/"))
        .flat_map(|diagnostic| diagnostic.measurements().map(|measurement| measurement.time))
        .collect();
    frames.sort_unstable();
    frames.dedup();
    for diagnostic in store.iter() {
        let path = diagnostic.path().as_str();
        let Some(rest) = path.strip_prefix("render/") else { continue };
        let (name, gpu) = if let Some(name) = rest.strip_suffix("/elapsed_gpu") {
            (name, true)
        } else if let Some(name) = rest.strip_suffix("/elapsed_cpu") {
            (name, false)
        } else {
            continue;
        };
        // A pass that no longer runs (closed view, effect off) keeps
        // its last value in the diagnostics: after a second without measurements it is
        // removed.
        let fresh = diagnostic.measurement().is_some_and(|m| m.time.elapsed() < Duration::from_secs(1));
        if !fresh {
            continue;
        }
        let Some((avg, value)) = per_frame(diagnostic, &frames) else { continue };
        for (list, v) in [(&mut average, avg), (&mut last, value)] {
            let entry = match list.iter_mut().position(|p| p.name == name) {
                Some(i) => &mut list[i],
                None => {
                    list.push(PassTiming { name: name.to_owned(), gpu_ms: None, cpu_ms: None });
                    list.last_mut().expect("just added")
                }
            };
            if gpu {
                entry.gpu_ms = Some(v);
            } else {
                entry.cpu_ms = Some(v);
            }
        }
    }
    let key = |p: &PassTiming| p.gpu_ms.or(p.cpu_ms).unwrap_or(0.0);
    average.sort_by(|a, b| key(b).total_cmp(&key(a)));
    let total = |list: &[PassTiming]| {
        let top: Vec<f64> = list.iter().filter(|p| !p.name.contains('/')).filter_map(|p| p.gpu_ms).collect();
        (!top.is_empty()).then(|| top.iter().sum())
    };
    timings.total_ms = total(&average);
    timings.last_total_ms = total(&last);
    timings.passes = average;
    timings.last = last;
}

/// What a pass costs in a frame, the average and the last one. A pass that runs several
/// times in a frame (once per layer, or for two cameras in a split screen) leaves as many
/// measurements, all with the time of that frame: they are added up. One that does not run
/// at every frame costs nothing in the others: `all` has the times of every frame, in order.
fn per_frame(diagnostic: &Diagnostic, all: &[Instant]) -> Option<(f64, f64)> {
    let mut frames: Vec<(Instant, f64)> = Vec::new();
    for measurement in diagnostic.measurements() {
        match frames.last_mut() {
            Some((time, sum)) if *time == measurement.time => *sum += measurement.value,
            _ => frames.push((measurement.time, measurement.value)),
        }
    }
    let (last_time, last) = *frames.last()?;
    // The history may begin in the middle of a frame.
    let whole = if frames.len() > 1 { &frames[1..] } else { &frames[..] };
    let since = all.len() - all.partition_point(|time| *time < whole[0].0);
    let average = whole.iter().map(|(_, sum)| sum).sum::<f64>() / since.max(whole.len()) as f64;
    Some((average, if all.last().is_none_or(|time| *time == last_time) { last } else { 0.0 }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pass_that_runs_twice_in_a_frame_is_added_up() {
        use bevy::diagnostic::DiagnosticMeasurement;
        let mut diagnostic = Diagnostic::new(DiagnosticPath::new("render/terrain/elapsed_gpu"));
        let start = Instant::now();
        for frame in 0..4u32 {
            for value in [1.0, 2.0] {
                diagnostic.add_measurement(DiagnosticMeasurement { time: start + Duration::from_millis(16) * frame, value });
            }
        }
        let all: Vec<Instant> = (0..4u32).map(|frame| start + Duration::from_millis(16) * frame).collect();
        assert_eq!(per_frame(&diagnostic, &all), Some((3.0, 3.0)));
        // Frames without it: twice as many since the first whole one, and the last among them.
        let all: Vec<Instant> = (0..7u32).map(|frame| start + Duration::from_millis(16) * frame).collect();
        assert_eq!(per_frame(&diagnostic, &all), Some((1.5, 0.0)));
    }

    #[test]
    fn allocations_are_grouped_by_subsystem() {
        let groups = group_allocations(
            [
                ("facet_pages", 100),
                ("patina_surface_cache_atlas", 50),
                ("facet_hzb", 20),
                ("particles_buffer", 5),
                ("", 7),
                ("mesh_allocator_slab", 30),
            ]
            .into_iter(),
        );
        assert_eq!(groups[0], MemoryGroup { name: "Facet".into(), bytes: 120, allocations: 2 });
        assert_eq!(groups[1].name, "Patina");
        assert!(groups.iter().any(|g| g.name == "VFX" && g.bytes == 5));
        assert!(groups.iter().any(|g| g.name == "Meshes" && g.bytes == 30));
        assert!(groups.iter().any(|g| g.name == "Unlabeled" && g.bytes == 7));
    }

    #[test]
    fn texture_bytes_count_mips_and_blocks() {
        use bevy::render::render_resource::{Extent3d, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages};
        let mut descriptor = TextureDescriptor {
            label: None,
            size: Extent3d { width: 4, height: 4, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        };
        assert_eq!(texture_bytes(&descriptor), 64);
        descriptor.mip_level_count = 3; // 4x4 + 2x2 + 1x1
        assert_eq!(texture_bytes(&descriptor), (16 + 4 + 1) * 4);
        descriptor.format = TextureFormat::Bc1RgbaUnorm; // 4x4 blocks of 8 bytes
        descriptor.mip_level_count = 1;
        assert_eq!(texture_bytes(&descriptor), 8);
    }
}
