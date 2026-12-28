//! Profiler, game side: CPU times per schedule, frame history, capture
//! of N frames, memory, counts and statistics overlay in the viewport.
//! The editor reads it with `oxide.profiler.*` (Profiler panel); GPU times
//! and the phases of the render world come from `oxide_render::profiler`.
//!
//! The frame schedules (First, PreUpdate, Update, PostUpdate, Last…) are
//! measured with "marker" schedules inserted between one and the other in
//! `MainScheduleOrder`: each takes the time, and the difference between two
//! markers is the time of the schedule in between. No Bevy
//! features and no Tracy needed.
//!
//! Outside the editor it is turned on with `--oxide-profiler` (or by showing the
//! overlay right away with `--oxide-stat unit|gpu`).

use std::collections::VecDeque;
use oxide_platform::time::Instant;

use bevy::app::MainScheduleOrder;
use bevy::ecs::schedule::{InternedScheduleLabel, ScheduleLabel};
use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::profiler::{
    CaptureRequest, CaptureState, CapturedFrame, Corner, Counts, FrameHistory, FrameSample, HistoryRequest, MemoryStats, OverlayMode,
    ProfilerSnapshot, SetOverlay, Timing, methods,
};
use oxide_remote::{EditorOnly, OxideRemotePlugin, internal_error, parse_params};
use serde_json::Value;

/// Frames kept in the history (the panel's graph).
const HISTORY: usize = 1200;
/// Frames over which averages and maxima of the snapshot are computed.
const WINDOW: usize = 30;
/// The longest capture that is accepted.
const MAX_CAPTURE: u32 = 10_000;

pub fn register(remote: OxideRemotePlugin) -> OxideRemotePlugin {
    remote
        .with_method(methods::SNAPSHOT, snapshot_method)
        .with_method(methods::HISTORY, history_method)
        .with_method(methods::CAPTURE, capture_method)
        .with_method(methods::CAPTURE_RESULT, capture_result_method)
        .with_method(methods::OVERLAY, overlay_method)
}

pub struct ProfilerPlugin {
    /// The game runs in the editor: the profiler is always on.
    pub hosted: bool,
}

impl ProfilerPlugin {
    fn enabled(&self) -> bool {
        self.hosted || std::env::args().any(|arg| arg == "--oxide-profiler" || arg == "--oxide-stat" || arg == "--oxide-timing")
    }
}

fn cli_overlay() -> Option<OverlayMode> {
    let args: Vec<String> = std::env::args().collect();
    let index = args.iter().position(|arg| arg == "--oxide-stat")?;
    Some(args.get(index + 1).and_then(|mode| OverlayMode::parse(mode)).unwrap_or(OverlayMode::Unit))
}

impl Plugin for ProfilerPlugin {
    fn build(&self, app: &mut App) {
        let enabled = self.enabled();
        app.insert_resource(Profiler { enabled, ..default() })
            .insert_resource(Overlay { mode: cli_overlay().unwrap_or_default(), ..default() })
            .init_resource::<crate::unit_graph::UnitGraph>()
            .add_systems(Update, update_overlay);
        if !enabled {
            return;
        }
        #[cfg(feature = "render")]
        app.add_plugins(oxide_render::profiler::RenderProfilerPlugin);
        // Bevy holds a game without the focus at 60 frames a second: what is measured
        // from a terminal would be that limit, and a graphics card that slows down with it.
        #[cfg(feature = "render")]
        if !self.hosted {
            use bevy::winit::{UpdateMode, WinitSettings};
            app.insert_resource(WinitSettings { focused_mode: UpdateMode::Continuous, unfocused_mode: UpdateMode::Continuous });
        }
    }

    /// After all the plugins, when the order of the schedules is decided.
    fn cleanup(&self, app: &mut App) {
        if !self.enabled() {
            return;
        }
        let labels = app.world().resource::<MainScheduleOrder>().labels.clone();
        let mut order = Vec::with_capacity(labels.len() * 2 + 1);
        let mut names = Vec::with_capacity(labels.len());
        for (index, label) in labels.iter().enumerate() {
            order.push(Mark(index as u8).intern());
            order.push(*label);
            names.push(schedule_name(*label));
        }
        order.push(Mark(labels.len() as u8).intern());
        for index in 0..=labels.len() {
            let last = index == labels.len();
            let mut schedule = Schedule::new(Mark(index as u8));
            if last {
                schedule.add_systems(finish_frame);
            } else {
                schedule.add_systems(move |mut profiler: ResMut<Profiler>| profiler.mark(index));
            }
            app.add_schedule(schedule);
        }
        app.world_mut().resource_mut::<MainScheduleOrder>().labels = order;
        let mut profiler = app.world_mut().resource_mut::<Profiler>();
        profiler.marks = vec![None; labels.len() + 1];
        profiler.schedules = names;
    }
}

fn schedule_name(label: InternedScheduleLabel) -> String {
    format!("{label:?}")
}

/// Marker between the frame schedules.
#[derive(ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct Mark(u8);

/// A recorded frame, complete.
#[derive(Clone, Default)]
struct Row {
    sample: FrameSample,
    main: Vec<f32>,
    render: Vec<f32>,
}

#[derive(Resource, Default)]
pub struct Profiler {
    enabled: bool,
    marks: Vec<Option<Instant>>,
    schedules: Vec<String>,
    frame: u64,
    last_start: Option<Instant>,
    rows: VecDeque<Row>,
    capture: CaptureState,
}

impl Profiler {
    fn mark(&mut self, index: usize) {
        if let Some(slot) = self.marks.get_mut(index) {
            *slot = Some(Instant::now());
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    fn render_phase_names() -> Vec<String> {
        #[cfg(feature = "render")]
        {
            oxide_render::profiler::RENDER_PHASES.iter().map(|name| format!("Render: {name}")).collect()
        }
        #[cfg(not(feature = "render"))]
        {
            Vec::new()
        }
    }

    /// The columns of the capture: the schedules and, if the renderer is there, its phases.
    fn cpu_columns(&self, render_phases: usize) -> Vec<String> {
        self.schedules.iter().cloned().chain(Self::render_phase_names().into_iter().take(render_phases)).collect()
    }

    /// Averages and maxima over the latest frames.
    fn timings(&self) -> (Vec<Timing>, Vec<Timing>) {
        let rows: Vec<&Row> = self.rows.iter().rev().take(WINDOW).collect();
        let summarize = |names: &[String], pick: &dyn Fn(&Row) -> &Vec<f32>| -> Vec<Timing> {
            names
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let values: Vec<f32> = rows.iter().filter_map(|row| pick(row).get(i).copied()).collect();
                    let ms = if values.is_empty() { 0.0 } else { values.iter().sum::<f32>() / values.len() as f32 };
                    let max_ms = values.iter().copied().fold(0.0f32, f32::max);
                    Timing { name: name.clone(), ms: f64::from(ms), max_ms: f64::from(max_ms) }
                })
                .collect()
        };
        (summarize(&self.schedules, &|row| &row.main), summarize(&Self::render_phase_names(), &|row| &row.render))
    }

    /// The last `count` frames, oldest first.
    pub(crate) fn recent(&self, count: usize) -> Vec<FrameSample> {
        let skip = self.rows.len().saturating_sub(count);
        self.rows.iter().skip(skip).map(|row| row.sample).collect()
    }

    fn average_frame_ms(&self) -> Option<f64> {
        let values: Vec<f32> = self.rows.iter().rev().take(WINDOW).map(|row| row.sample.frame_ms).filter(|ms| *ms > 0.0).collect();
        (!values.is_empty()).then(|| f64::from(values.iter().sum::<f32>() / values.len() as f32))
    }
}

/// The last marker: closes the frame and puts it in the history.
fn finish_frame(world: &mut World) {
    let now = Instant::now();
    #[cfg(feature = "render")]
    let (render, gpu_ms, gpu_last, views, command_buffers) = {
        let render = world.get_resource::<oxide_render::profiler::RenderProfileShared>().map(|shared| shared.read());
        let gpu = world.get_resource::<oxide_render::profiler::GpuTimings>();
        let gpu_ms = gpu.and_then(|g| g.last_frame_ms.or(g.last_total_ms)).unwrap_or(0.0) as f32;
        let (views, command_buffers) = gpu.map_or((0, 0), |g| (g.views, g.command_buffers));
        let gpu_last = gpu.map(|g| g.last.clone()).unwrap_or_default();
        (render.map(|r| r.phases.to_vec()).unwrap_or_default(), gpu_ms, gpu_last, views, command_buffers)
    };
    #[cfg(not(feature = "render"))]
    let (render, gpu_ms, gpu_last, views, command_buffers): (Vec<f32>, f32, Vec<oxide_protocol::profiler::PassTiming>, u32, u32) = (Vec::new(), 0.0, Vec::new(), 0, 0);

    let mut profiler = world.resource_mut::<Profiler>();
    let marks = std::mem::take(&mut profiler.marks);
    let count = marks.len();
    let mut main = Vec::with_capacity(count.saturating_sub(1));
    for window in marks.windows(2) {
        main.push(match (window[0], window[1]) {
            (Some(start), Some(end)) => end.saturating_duration_since(start).as_secs_f32() * 1000.0,
            _ => 0.0,
        });
    }
    if let Some(last) = main.last_mut()
        && let Some(Some(start)) = marks.get(count.saturating_sub(2))
    {
        // The last interval ends now (the final marker is this system).
        *last = now.saturating_duration_since(*start).as_secs_f32() * 1000.0;
    }
    let start = marks.first().copied().flatten();
    profiler.marks = vec![None; count];
    let frame_ms = match (profiler.last_start, start) {
        (Some(previous), Some(start)) => start.saturating_duration_since(previous).as_secs_f32() * 1000.0,
        _ => 0.0,
    };
    profiler.last_start = start;
    profiler.frame += 1;
    let sample = FrameSample {
        frame: profiler.frame,
        frame_ms,
        game_ms: main.iter().sum(),
        render_ms: render.iter().sum(),
        gpu_ms,
        views,
        command_buffers,
    };
    if profiler.capture.requested > 0 && !profiler.capture.done() {
        let cpu: Vec<f32> = main.iter().chain(&render).copied().collect();
        if profiler.capture.frames.is_empty() {
            profiler.capture.cpu_columns = profiler.cpu_columns(render.len());
            profiler.capture.gpu_columns = gpu_last.iter().map(|pass| pass.name.clone()).collect();
        }
        let gpu: Vec<f32> = profiler
            .capture
            .gpu_columns
            .iter()
            .map(|name| gpu_last.iter().find(|pass| &pass.name == name).and_then(|pass| pass.gpu_ms.or(pass.cpu_ms)).map_or(f32::NAN, |ms| ms as f32))
            .collect();
        profiler.capture.frames.push(CapturedFrame { sample, cpu, gpu });
    }
    if profiler.rows.len() >= HISTORY {
        profiler.rows.pop_front();
    }
    profiler.rows.push_back(Row { sample, main, render });
}

fn profiler_res(profiler: Option<ResMut<Profiler>>) -> Result<ResMut<Profiler>, bevy::remote::BrpError> {
    profiler.ok_or_else(|| internal_error("the profiler is not available in this game"))
}

fn to_json<T: serde::Serialize>(value: T) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

/// `oxide.profiler.snapshot`.
fn snapshot_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let Some(profiler) = world.get_resource::<Profiler>() else {
        return Err(internal_error("the profiler is not available in this game"));
    };
    if !profiler.enabled {
        return Err(internal_error("the profiler is off: start the game with --oxide-profiler"));
    }
    let (cpu_main, cpu_render) = profiler.timings();
    let frame = profiler.frame;
    let frame_ms = profiler.average_frame_ms();
    let overlay = world.get_resource::<Overlay>().map(|o| o.mode).unwrap_or_default();
    let mut snapshot = ProfilerSnapshot {
        frame,
        fps: frame_ms.filter(|ms| *ms > 0.0).map(|ms| 1000.0 / ms),
        frame_ms,
        cpu_main,
        cpu_render,
        overlay,
        tracy: cfg!(feature = "tracy"),
        counts: counts(world),
        memory: MemoryStats { ..process_memory() },
        ..default()
    };
    #[cfg(feature = "gameplay")]
    if let Some(history) = world.get_resource::<oxide_gameplay::ai::debug::AiHistory>() {
        let costs = ["AI queries", "AI senses"].into_iter().zip(history.cost());
        snapshot.cpu_ai = costs
            .filter(|(_, (_, peak))| *peak >= 1.0)
            .map(|(name, (micros, peak))| Timing { name: name.into(), ms: f64::from(micros) / 1000.0, max_ms: f64::from(peak) / 1000.0 })
            .collect();
    }
    #[cfg(feature = "render")]
    {
        if let Some(gpu) = world.get_resource::<oxide_render::profiler::GpuTimings>() {
            snapshot.gpu = gpu.passes.clone();
            snapshot.gpu_total_ms = gpu.total_ms;
            snapshot.gpu_frame_ms = gpu.frame_ms;
            snapshot.counts.views = gpu.views;
            snapshot.counts.command_buffers = gpu.command_buffers;
        }
        if let Some(shared) = world.get_resource::<oxide_render::profiler::RenderProfileShared>() {
            let render = shared.read();
            snapshot.gpu_timestamps = render.gpu_timestamps;
            snapshot.memory.vram_allocated = render.vram_allocated;
            snapshot.memory.vram_reserved = render.vram_reserved;
            snapshot.memory.vram_groups = render.vram_groups;
            snapshot.memory.textures = render.textures;
            snapshot.memory.texture_bytes = render.texture_bytes;
            snapshot.counts.facet_clusters = render.facet_clusters;
        }
        if let Some(atlases) = world.get_resource::<oxide_render::virtual_texture::VirtualTextureShared>() {
            snapshot.virtual_textures = atlases.read();
        }
    }
    to_json(snapshot)
}

fn counts(world: &mut World) -> Counts {
    let entities = world.entities().count_spawned() as u64;
    let meshes = world.query_filtered::<(), With<Mesh3d>>().iter(world).count() as u64;
    let cameras = world.query_filtered::<(), (With<Camera>, Without<EditorOnly>)>().iter(world).count() as u64;
    let mut lights = 0u64;
    let mut shadows = 0u64;
    for enabled in world.query::<&PointLight>().iter(world).map(|l| l.shadow_maps_enabled) {
        lights += 1;
        shadows += u64::from(enabled);
    }
    for enabled in world.query::<&SpotLight>().iter(world).map(|l| l.shadow_maps_enabled) {
        lights += 1;
        shadows += u64::from(enabled);
    }
    for enabled in world.query::<&DirectionalLight>().iter(world).map(|l| l.shadow_maps_enabled) {
        lights += 1;
        shadows += u64::from(enabled);
    }
    #[allow(unused_mut)]
    let mut counts = Counts { entities, meshes, cameras, lights, shadow_casting_lights: shadows, ..default() };
    #[cfg(feature = "render")]
    {
        if let Some(maps) = world.get_resource::<oxide_render::light_shadows::LightShadowMaps>() {
            (counts.light_shadow_maps_drawn, counts.light_shadow_maps) = maps.read();
        }
        counts.facet_meshes = world.query_filtered::<(), With<oxide_render::facet::FacetMesh3d>>().iter(world).count() as u64;
        counts.particle_effects =
            world.query_filtered::<(), With<oxide_render::vfx::ParticleEffect>>().iter(world).count() as u64;
    }
    counts
}

/// Working set and private memory of the process (Windows).
fn process_memory() -> MemoryStats {
    #[cfg(windows)]
    {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut counters = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        // SAFETY: the structure is initialized and `cb` gives its size;
        // the pseudo-handle of the current process must not be closed.
        let ok = unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
                counters.cb,
            )
        };
        if ok.is_ok() {
            return MemoryStats {
                process_bytes: Some(counters.WorkingSetSize as u64),
                process_private_bytes: Some(counters.PrivateUsage as u64),
                ..default()
            };
        }
    }
    MemoryStats::default()
}

/// `oxide.profiler.history`.
fn history_method(In(params): In<Option<Value>>, profiler: Option<ResMut<Profiler>>) -> BrpResult {
    let request: HistoryRequest = if params.is_some() { parse_params(params)? } else { HistoryRequest::default() };
    let profiler = profiler_res(profiler)?;
    let frames = profiler.rows.iter().map(|row| row.sample).filter(|sample| sample.frame > request.since).collect();
    to_json(FrameHistory { frames })
}

/// `oxide.profiler.capture`.
fn capture_method(In(params): In<Option<Value>>, profiler: Option<ResMut<Profiler>>) -> BrpResult {
    let request: CaptureRequest = parse_params(params)?;
    let mut profiler = profiler_res(profiler)?;
    if !profiler.enabled {
        return Err(internal_error("the profiler is off: start the game with --oxide-profiler"));
    }
    if request.frames == 0 || request.frames > MAX_CAPTURE {
        return Err(internal_error(format!("frames must be between 1 and {MAX_CAPTURE}")));
    }
    profiler.capture = CaptureState { requested: request.frames, ..default() };
    Ok(Value::Null)
}

/// `oxide.profiler.capture_result`.
fn capture_result_method(In(_): In<Option<Value>>, profiler: Option<ResMut<Profiler>>) -> BrpResult {
    let profiler = profiler_res(profiler)?;
    to_json(&profiler.capture)
}

/// `oxide.profiler.overlay`.
fn overlay_method(In(params): In<Option<Value>>, overlay: Option<ResMut<Overlay>>, profiler: Option<Res<Profiler>>) -> BrpResult {
    let request: SetOverlay = parse_params(params)?;
    if needs_profiler(request.mode) && !profiler.is_some_and(|p| p.enabled) {
        return Err(internal_error("the profiler is off: start the game with --oxide-profiler"));
    }
    let mut overlay = overlay.ok_or_else(|| internal_error("the profiler is not available in this game"))?;
    overlay.mode = request.mode;
    overlay.corner = request.corner;
    overlay.graph_corner = request.graph_corner;
    Ok(Value::Null)
}

/// The modes that read the profiler times (`Fps` needs only the frame time).
pub fn needs_profiler(mode: OverlayMode) -> bool {
    matches!(mode, OverlayMode::Unit | OverlayMode::UnitGraph | OverlayMode::Gpu)
}

/// The statistics overlay in the viewport.
#[derive(Resource, Default)]
pub struct Overlay {
    pub mode: OverlayMode,
    /// Where the values go.
    pub corner: Corner,
    /// Where the graph of `unitgraph` goes; `None` under the values.
    pub graph_corner: Option<Corner>,
    node: Option<Entity>,
    last_update: Option<Instant>,
    /// Average frame duration in seconds, for `stat fps`.
    frame_secs: f32,
}

#[derive(Component)]
struct OverlayText;

fn update_overlay(world: &mut World) {
    let delta = world.get_resource::<Time<Real>>().map_or(0.0, |time| time.delta_secs());
    if delta > 0.0 {
        let mut overlay = world.resource_mut::<Overlay>();
        overlay.frame_secs = if overlay.frame_secs > 0.0 { overlay.frame_secs * 0.9 + delta * 0.1 } else { delta };
    }
    let mode = world.resource::<Overlay>().mode;
    let node = world.resource::<Overlay>().node;
    // An entity removed from outside (scene change) is recreated.
    let node = node.filter(|entity| world.get_entity(*entity).is_ok());
    let unit = matches!(mode, OverlayMode::Unit | OverlayMode::UnitGraph);
    if unit || world.resource::<crate::unit_graph::UnitGraph>().root.is_some() {
        // Unit and Unit Graph have their own overlay, with coloured rows; leaving them removes it.
        let (corner, graph_corner) = (world.resource::<Overlay>().corner, world.resource::<Overlay>().graph_corner);
        let layout = crate::unit_graph::Layout { with_graph: mode == OverlayMode::UnitGraph, corner, graph_corner };
        crate::unit_graph::update(world, unit.then_some(layout));
        if unit {
            if let Some(entity) = node {
                world.entity_mut(entity).despawn();
            }
            world.resource_mut::<Overlay>().node = None;
            return;
        }
    }
    if mode == OverlayMode::Off {
        if let Some(entity) = node {
            world.entity_mut(entity).despawn();
        }
        world.resource_mut::<Overlay>().node = None;
        return;
    }
    let due = world.resource::<Overlay>().last_update.is_none_or(|t| t.elapsed().as_secs_f32() >= 0.25);
    if node.is_some() && !due {
        return;
    }
    let text = overlay_text(world, mode);
    let px = crate::unit_graph::ui_px(world);
    let entity = match node {
        Some(entity) => entity,
        None => world
            .spawn((
                Name::new("Stats Overlay"),
                EditorOnly,
                oxide_remote::editor::ViewportOverlay,
                Node {
                    position_type: PositionType::Absolute,
                    padding: UiRect::axes(Val::Px(px(8.0)), Val::Px(px(6.0))),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.6)),
                GlobalZIndex(i32::MAX - 1),
                Pickable::IGNORE,
                children![(Text::new(""), TextFont { font_size: FontSize::Px(px(16.0)), ..default() }, TextColor(Color::srgb(0.85, 0.95, 0.85)), OverlayText, Pickable::IGNORE)],
            ))
            .id(),
    };
    let corner = world.resource::<Overlay>().corner;
    if let Some(mut node) = world.get_mut::<Node>(entity) {
        crate::unit_graph::place(&mut node, corner, &px);
    }
    let child = world.entity(entity).get::<Children>().and_then(|children| children.first().copied());
    if let Some(child) = child
        && let Some(mut value) = world.get_mut::<Text>(child)
    {
        value.0 = text;
    }
    let mut overlay = world.resource_mut::<Overlay>();
    overlay.node = Some(entity);
    overlay.last_update = Some(Instant::now());
}

fn overlay_text(world: &World, mode: OverlayMode) -> String {
    if mode == OverlayMode::Fps {
        let secs = world.resource::<Overlay>().frame_secs;
        let fps = if secs > 0.0 { 1.0 / secs } else { 0.0 };
        return format!("{fps:.0} FPS  {:.2} ms", secs * 1000.0);
    }
    let Some(profiler) = world.get_resource::<Profiler>() else { return String::new() };
    let frame_ms = profiler.average_frame_ms().unwrap_or(0.0);
    #[cfg(feature = "render")]
    let gpu = world.get_resource::<oxide_render::profiler::GpuTimings>().cloned().unwrap_or_default();
    let mut out = String::new();
    match mode {
        // Unit and Unit Graph: `unit_graph`, with coloured rows.
        OverlayMode::Off | OverlayMode::Fps | OverlayMode::Unit | OverlayMode::UnitGraph => {}
        OverlayMode::Gpu => {
            #[cfg(feature = "render")]
            {
                out.push_str(&format!("GPU {:.2} ms   Frame {frame_ms:.2} ms\n", gpu.frame_ms.or(gpu.total_ms).unwrap_or(0.0)));
                for pass in gpu.passes.iter().filter(|p| !p.name.contains('/')).take(14) {
                    match pass.gpu_ms {
                        Some(ms) => out.push_str(&format!("{ms:6.2}  {}\n", pass.name)),
                        None => out.push_str(&format!("  cpu {:5.2}  {}\n", pass.cpu_ms.unwrap_or(0.0), pass.name)),
                    }
                }
                if out.ends_with('\n') {
                    out.pop();
                }
            }
            #[cfg(not(feature = "render"))]
            out.push_str("GPU timings need the renderer");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_are_timed_between_marks() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(ProfilerPlugin { hosted: true });
        app.add_systems(Update, || std::thread::sleep(std::time::Duration::from_millis(3)));
        app.finish();
        app.cleanup();
        for _ in 0..4 {
            app.update();
        }
        let profiler = app.world().resource::<Profiler>();
        assert_eq!(profiler.frame, 4);
        assert!(profiler.schedules.iter().any(|name| name == "Update"), "{:?}", profiler.schedules);
        let (main, _) = profiler.timings();
        let update = main.iter().find(|t| t.name == "Update").expect("Update measured");
        assert!(update.ms >= 2.5, "Update {} ms", update.ms);
        let first = main.iter().find(|t| t.name == "First").expect("First measured");
        assert!(first.ms < update.ms);
        let last = profiler.rows.back().expect("one frame").sample;
        assert!(last.frame_ms >= 2.5 && last.game_ms >= 2.5, "{last:?}");
    }

    #[test]
    fn capture_collects_the_requested_frames() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_plugins(ProfilerPlugin { hosted: true });
        app.finish();
        app.cleanup();
        app.update();
        app.world_mut().resource_mut::<Profiler>().capture = CaptureState { requested: 3, ..default() };
        for _ in 0..5 {
            app.update();
        }
        let capture = &app.world().resource::<Profiler>().capture;
        assert!(capture.done());
        assert_eq!(capture.frames.len(), 3);
        assert_eq!(capture.frames[0].cpu.len(), capture.cpu_columns.len());
        assert!(capture.to_csv().lines().count() == 4);
    }
}
