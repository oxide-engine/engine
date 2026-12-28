//! Outputs (`docs/live.md`, "Outputs and show mode" and "Phase 4
//! decisions"): extra windows of the game on monitors, projectors and LED
//! walls.
//!
//! Each output shows a picture — a camera of the level rendered at the
//! output's canvas size (shared through [`crate::capture`]), a region of
//! it, a test card, or a texture another program shares with Spout —
//! through a last pass that warps it (four corners and a grid,
//! [`warp`]) and fades its edges for overlapping projectors
//! (`output.wesl`). The picture before warp and blend can also be shared
//! with Spout ([`spout`]) and recorded to a video file ([`record`]): these
//! two only on Windows, elsewhere they answer with an error.
//!
//! The outputs belong to the project: `Content/live/outputs.ron`
//! ([`oxide_protocol::outputs::OutputsFile`]), read and written here; the
//! editor edits them through `oxide.live.outputs.*` ([`brp`]).
//!
//! Windows are open when someone opens them (the Outputs panel, the
//! control API) and always in show mode. Each window has its own 2D camera
//! on its own render layer, so nothing else of the game draws there.

pub mod brp;
#[cfg_attr(not(windows), path = "record_none.rs")]
pub mod record;
#[cfg_attr(not(windows), path = "spout_none.rs")]
pub mod spout;
pub mod warp;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{ClearColorConfig, RenderTarget, ScalingMode};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::diagnostic::FrameCount;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::gpu_readback::{Readback, ReadbackComplete};
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;
use bevy::sprite_render::{AlphaMode2d, Material2d, Material2dPlugin};
use bevy::window::{CursorOptions, Monitor, MonitorSelection, PrimaryMonitor, PrimaryWindow, WindowMode, WindowPosition, WindowRef, WindowResolution};
use oxide_protocol::outputs::{MonitorRow, OUTPUTS_FILE, OutputConfig, OutputSource, OutputWindow, OutputsFile};

use crate::capture::{CameraCaptures, LevelCameras, find_camera, main_camera};
use warp::Handle as WarpHandle;

pub const SHADER_PATH: &str = "embedded://oxide_live/outputs/output.wesl";

/// The first render layer of the outputs (one per output after it).
const FIRST_LAYER: usize = 24;
/// Undo steps kept.
const UNDO_STEPS: usize = 100;
/// Handle radius on screen, in pixels; a click this close grabs it.
const HANDLE_RADIUS: f32 = 9.0;
const GRAB_DISTANCE: f32 = 26.0;

/// The outputs of the project and what they are doing.
#[derive(Resource, Default)]
pub struct Outputs {
    pub file: OutputsFile,
    content_dir: Option<PathBuf>,
    /// The windows are open (Outputs panel, control API).
    pub open: bool,
    /// Show mode: every enabled output open, no handles, no cursor.
    pub show: bool,
    /// The output whose handles are shown.
    pub calibrating: Option<String>,
    /// The handle the keyboard moves (Tab cycles).
    pub selected: Option<WarpHandle>,
    drag: Option<Drag>,
    /// The last `set` was part of a drag (see `OutputSet::live`).
    pub live_edit: bool,
    undo: Vec<OutputsFile>,
    redo: Vec<OutputsFile>,
    /// Real time of the last change not written yet.
    dirty_at: Option<f64>,
    /// When the file was last read or written by us.
    file_time: Option<SystemTime>,
    last_check: f64,
    pub error: Option<String>,
    pub live: HashMap<String, OutputLive>,
}

struct Drag {
    output: String,
    handle: WarpHandle,
    /// Handle position minus cursor, in 0..1 of the window.
    offset: Vec2,
}

/// The runtime side of one output (not saved).
#[derive(Default)]
pub struct OutputLive {
    window: Option<Entity>,
    camera: Option<Entity>,
    mesh: Option<Entity>,
    material: Option<Handle<OutputMaterial>>,
    handles: Vec<Entity>,
    /// The warp the mesh was built from.
    built: Option<oxide_protocol::outputs::Warp>,
    /// Placement the window was made with.
    placed: Option<(OutputWindow, Option<Entity>)>,
    /// Times the window size was asked again (see `sync_windows`).
    size_fixes: u8,
    /// The window was closed by hand: it stays closed until the outputs are
    /// opened again.
    dismissed: bool,
    pub picture: Option<Handle<Image>>,
    pub picture_size: UVec2,
    pub showing: String,
    pub error: Option<String>,
    pub window_size: UVec2,
    pub monitor: Option<String>,
    readback: Option<(Entity, Handle<Image>)>,
    pub spout: Option<spout::Sender>,
    pub recorder: Option<record::Recorder>,
    pub last_recording: Option<String>,
}

impl OutputLive {
    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }
}

/// Marks the window, camera, mesh and handles of an output.
#[derive(Component, Clone)]
pub struct OutputPart {
    pub output: String,
}

/// Marks a readback helper (Spout, recording) of an output.
#[derive(Component, Clone)]
pub struct OutputReadback {
    pub output: String,
}

/// Uniform of [`OutputMaterial`] (see `output.wesl`).
#[derive(Clone, Copy, Default, Debug, ShaderType)]
pub struct OutputUniform {
    pub region: Vec4,
    pub blend: Vec4,
    pub params: Vec4,
    pub grid: Vec4,
}

/// The last pass of an output: picture, region, blend.
#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub struct OutputMaterial {
    #[uniform(0)]
    pub output: OutputUniform,
    #[texture(1)]
    #[sampler(2)]
    pub picture: Handle<Image>,
}

impl Material2d for OutputMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(SHADER_PATH.into())
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Opaque
    }
}

/// Keeps the shader loaded and the test cards.
#[derive(Resource, Default)]
pub struct OutputAssets {
    shader: Option<Handle<Shader>>,
    patterns: HashMap<UVec2, Handle<Image>>,
    black: Option<Handle<Image>>,
    handle_mesh: Option<Handle<Mesh>>,
}

impl Outputs {
    pub fn get(&self, name: &str) -> Option<&OutputConfig> {
        self.file.outputs.iter().find(|o| o.name == name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut OutputConfig> {
        self.file.outputs.iter_mut().find(|o| o.name == name)
    }

    /// Remembers the outputs as they are, for undo, before a change.
    pub fn checkpoint(&mut self) {
        self.live_edit = false;
        if self.undo.last() != Some(&self.file) {
            self.undo.push(self.file.clone());
            if self.undo.len() > UNDO_STEPS {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
    }

    /// A change was made: saved half a second after the last one.
    pub fn changed(&mut self, now: f64) {
        self.dirty_at = Some(now);
    }

    pub fn can_undo(&self) -> bool {
        self.undo.last().is_some_and(|last| *last != self.file) || self.undo.len() > 1
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undo (or redo) the last change; `false` when there is none.
    pub fn undo(&mut self, redo: bool, now: f64) -> bool {
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        // Skip states equal to the current one.
        while from.last() == Some(&self.file) {
            from.pop();
        }
        let Some(previous) = from.pop() else { return false };
        to.push(std::mem::replace(&mut self.file, previous));
        self.fix_names();
        self.dirty_at = Some(now);
        true
    }

    /// A name for a new output, unique.
    pub fn free_name(&self, base: &str) -> String {
        let base = base.trim();
        let base = if base.is_empty() { "Output" } else { base };
        if self.get(base).is_none() {
            return base.to_owned();
        }
        let stem = base.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end();
        (1..).map(|i| format!("{stem} {i}")).find(|name| self.get(name).is_none()).unwrap_or_else(|| base.to_owned())
    }

    /// Names must be unique and not empty: duplicates get a number.
    pub fn fix_names(&mut self) {
        let mut seen = std::collections::HashSet::new();
        for i in 0..self.file.outputs.len() {
            let mut name = self.file.outputs[i].name.trim().to_owned();
            if name.is_empty() {
                name = "Output".into();
            }
            if seen.contains(&name) {
                let stem = name.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end().to_owned();
                name = (1..).map(|n| format!("{stem} {n}")).find(|n| !seen.contains(n)).unwrap_or(name);
            }
            seen.insert(name.clone());
            self.file.outputs[i].name = name;
        }
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.content_dir.as_ref().map(|dir| dir.join(OUTPUTS_FILE))
    }

    /// `Saved/Recordings` of the project.
    pub fn recordings_dir(&self) -> Option<PathBuf> {
        self.content_dir.as_ref().and_then(|dir| dir.parent()).map(|project| project.join("Saved").join("Recordings"))
    }

    pub fn set_content_dir(&mut self, dir: Option<PathBuf>) {
        self.content_dir = dir;
        self.load();
    }

    /// Reads `Content/live/outputs.ron`; a missing file is no outputs.
    pub fn load(&mut self) {
        self.error = None;
        let Some(path) = self.path() else { return };
        match std::fs::read_to_string(&path) {
            Ok(text) => match ron::from_str::<OutputsFile>(&text) {
                Ok(file) => {
                    self.file = file;
                    self.fix_names();
                }
                Err(err) => {
                    warn!("{}: {err}", path.display());
                    self.error = Some(format!("{OUTPUTS_FILE}: {err}"));
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => self.file = OutputsFile::default(),
            Err(err) => self.error = Some(format!("{OUTPUTS_FILE}: {err}")),
        }
        self.file_time = modified(&path);
    }

    fn save(&mut self) {
        let Some(path) = self.path() else { return };
        let text = match ron::ser::to_string_pretty(&self.file, ron::ser::PrettyConfig::default()) {
            Ok(text) => text,
            Err(err) => {
                self.error = Some(err.to_string());
                return;
            }
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&path, text + "\n") {
            Ok(()) => {
                self.error = None;
                self.file_time = modified(&path);
            }
            Err(err) => self.error = Some(format!("{}: {err}", path.display())),
        }
    }

    /// Should the window of this output be on screen?
    fn wants_window(&self, config: &OutputConfig) -> bool {
        let live = self.live.get(&config.name);
        (self.open || self.show) && config.enabled && config.window != OutputWindow::Off && !live.is_some_and(|l| l.dismissed)
    }

    /// Does the output need a picture this frame (window, Spout, recording)?
    fn needs_picture(&self, config: &OutputConfig) -> bool {
        let live = self.live.get(&config.name);
        live.is_some_and(|l| l.window.is_some() || l.recorder.is_some()) || (config.enabled && !config.spout.trim().is_empty())
    }

    /// Opens or closes the windows (dismissed ones come back).
    pub fn set_open(&mut self, open: bool) {
        self.open = open;
        for live in self.live.values_mut() {
            live.dismissed = false;
        }
        if !open && !self.show {
            self.calibrating = None;
        }
    }

    pub fn set_show(&mut self, show: bool) {
        self.show = show;
        for live in self.live.values_mut() {
            live.dismissed = false;
        }
        if show {
            self.calibrating = None;
            self.drag = None;
        }
    }

    /// The output was renamed: its runtime follows.
    pub fn renamed(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        if let Some(live) = self.live.remove(old) {
            self.live.insert(new.to_owned(), live);
        }
        if self.calibrating.as_deref() == Some(old) {
            self.calibrating = Some(new.to_owned());
        }
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The monitors of the system in a stable order (the order they were found).
pub fn monitors(query: &Query<(Entity, &Monitor, Has<PrimaryMonitor>)>) -> Vec<(Entity, MonitorRow)> {
    let mut list: Vec<(Entity, &Monitor, bool)> = query.iter().collect();
    list.sort_by_key(|(entity, ..)| *entity);
    list.into_iter()
        .enumerate()
        .map(|(index, (entity, monitor, primary))| {
            (
                entity,
                MonitorRow {
                    index: index as u32,
                    name: monitor.name.clone().unwrap_or_else(|| format!("Monitor {}", index + 1)),
                    width: monitor.physical_width,
                    height: monitor.physical_height,
                    x: monitor.physical_position.x,
                    y: monitor.physical_position.y,
                    refresh_hz: monitor.refresh_rate_millihertz.map_or(0.0, |mhz| mhz as f32 / 1000.0),
                    primary,
                },
            )
        })
        .collect()
}

/// The monitor an output asks for: by name, else by index, else the
/// primary one.
fn resolve_monitor<'a>(list: &'a [(Entity, MonitorRow)], wanted: &oxide_protocol::outputs::MonitorRef) -> Option<&'a (Entity, MonitorRow)> {
    let name = wanted.name.trim();
    (!name.is_empty())
        .then(|| list.iter().find(|(_, m)| m.name == name))
        .flatten()
        .or_else(|| wanted.index.and_then(|index| list.get(index as usize)))
        .or_else(|| list.iter().find(|(_, m)| m.primary))
        .or_else(|| list.first())
}

/// Window settings for a placement on a monitor.
fn placement(window: &OutputWindow, monitor: Option<&(Entity, MonitorRow)>) -> (WindowMode, WindowPosition, UVec2) {
    let (origin, size) = monitor.map_or((IVec2::ZERO, UVec2::new(1920, 1080)), |(_, m)| (IVec2::new(m.x, m.y), UVec2::new(m.width.max(16), m.height.max(16))));
    match window {
        OutputWindow::Fullscreen { .. } => {
            let selection = monitor.map_or(MonitorSelection::Primary, |(entity, _)| MonitorSelection::Entity(*entity));
            (WindowMode::BorderlessFullscreen(selection), WindowPosition::At(origin), size)
        }
        OutputWindow::Window { x, y, width, height, .. } => (WindowMode::Windowed, WindowPosition::At(origin + IVec2::new(*x, *y)), UVec2::new((*width).clamp(16, 16384), (*height).clamp(16, 16384))),
        OutputWindow::Off => (WindowMode::Windowed, WindowPosition::Automatic, UVec2::new(16, 16)),
    }
}

fn warp_mesh(warp: &oxide_protocol::outputs::Warp) -> Mesh {
    let (vertices, indices) = warp::mesh(warp);
    let positions: Vec<[f32; 3]> = vertices.iter().map(|(p, _)| [p.x - 0.5, 0.5 - p.y, 0.0]).collect();
    let uvs: Vec<[f32; 2]> = vertices.iter().map(|(_, uv)| uv.to_array()).collect();
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// `Update`: windows, cameras and meshes of the outputs follow the settings
/// (open, closed, moved to another monitor, closed by hand).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn sync_windows(
    mut commands: Commands,
    mut outputs: ResMut<Outputs>,
    mut assets: ResMut<OutputAssets>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<OutputMaterial>>,
    monitor_query: Query<(Entity, &Monitor, Has<PrimaryMonitor>)>,
    mut windows: Query<(&mut Window, &mut CursorOptions), Without<PrimaryWindow>>,
    primary: Query<(), With<PrimaryWindow>>,
    mut layers: Query<&mut RenderLayers>,
) {
    let monitor_list = monitors(&monitor_query);
    let configs = outputs.file.outputs.clone();
    let names: Vec<String> = configs.iter().map(|c| c.name.clone()).collect();
    // A game without its own window (closed by hand) takes the outputs with it.
    let primary_gone = primary.is_empty();
    let black = assets.black.get_or_insert_with(|| images.add(Image::new_fill(Default::default(), bevy::render::render_resource::TextureDimension::D2, &[0, 0, 0, 255], bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb, RenderAssetUsages::default()))).clone();
    let show = outputs.show;
    for (slot, config) in configs.iter().enumerate() {
        let wanted = outputs.wants_window(config) && !primary_gone;
        let live = outputs.live.entry(config.name.clone()).or_default();
        // Closed by hand (or by the system).
        if let Some(window) = live.window
            && windows.get(window).is_err()
        {
            for entity in [live.camera.take(), live.mesh.take()].into_iter().flatten().chain(live.handles.drain(..)) {
                commands.entity(entity).try_despawn();
            }
            live.window = None;
            live.placed = None;
            live.built = None;
            live.dismissed = true;
            continue;
        }
        if !wanted {
            if let Some(window) = live.window.take() {
                for entity in [Some(window), live.camera.take(), live.mesh.take()].into_iter().flatten().chain(live.handles.drain(..)) {
                    commands.entity(entity).try_despawn();
                }
                live.placed = None;
                live.built = None;
            }
            continue;
        }
        let monitor = config.window.monitor().and_then(|m| resolve_monitor(&monitor_list, m));
        let (mode, position, size) = placement(&config.window, monitor);
        let layer = RenderLayers::layer(FIRST_LAYER + slot);
        let placed = (config.window.clone(), monitor.map(|(e, _)| *e));
        live.monitor = monitor.map(|(_, m)| m.name.clone());
        match live.window {
            None => {
                let part = OutputPart { output: config.name.clone() };
                let window = commands
                    .spawn((
                        Window {
                            title: format!("{} – Output", config.name),
                            decorations: false,
                            resizable: false,
                            mode,
                            position,
                            resolution: WindowResolution::new(size.x, size.y).with_scale_factor_override(1.0),
                            ..default()
                        },
                        CursorOptions { visible: !show, ..default() },
                        part.clone(),
                    ))
                    .id();
                let camera = commands
                    .spawn((
                        Camera2d,
                        Camera { order: 50 + slot as isize, clear_color: ClearColorConfig::Custom(Color::BLACK), ..default() },
                        RenderTarget::Window(WindowRef::Entity(window)),
                        Projection::Orthographic(OrthographicProjection { scaling_mode: ScalingMode::Fixed { width: 1.0, height: 1.0 }, ..OrthographicProjection::default_2d() }),
                        Tonemapping::None,
                        DebandDither::Disabled,
                        Msaa::Off,
                        layer.clone(),
                        part.clone(),
                        oxide_remote::EditorOnly,
                    ))
                    .id();
                let material = materials.add(OutputMaterial { output: OutputUniform::default(), picture: black.clone() });
                let mesh = commands
                    .spawn((
                        Mesh2d(meshes.add(warp_mesh(&config.warp))),
                        bevy::sprite_render::MeshMaterial2d(material.clone()),
                        Transform::default(),
                        layer.clone(),
                        part,
                        oxide_remote::EditorOnly,
                    ))
                    .id();
                live.window = Some(window);
                live.camera = Some(camera);
                live.mesh = Some(mesh);
                live.material = Some(material);
                live.built = Some(config.warp.clone());
                live.placed = Some(placed);
                live.window_size = size;
            }
            Some(window) => {
                if let Ok((mut current, mut cursor)) = windows.get_mut(window) {
                    if live.placed.as_ref() != Some(&placed) {
                        current.mode = mode;
                        current.position = position;
                        current.resolution.set_physical_resolution(size.x, size.y);
                        live.placed = Some(placed);
                        live.size_fixes = 0;
                    } else if mode == WindowMode::Windowed
                        && (current.physical_width(), current.physical_height()) != (size.x, size.y)
                        && live.size_fixes < 10
                    {
                        // A window created on a monitor with another scale
                        // factor comes out scaled: ask for the pixels again.
                        current.resolution.set_physical_resolution(size.x, size.y);
                        current.position = position;
                        live.size_fixes += 1;
                    }
                    let title = format!("{} – Output", config.name);
                    if current.title != title {
                        current.title = title;
                    }
                    if cursor.visible == show {
                        cursor.visible = !show;
                    }
                    live.window_size = UVec2::new(current.physical_width(), current.physical_height());
                }
                for entity in [live.camera, live.mesh].into_iter().flatten() {
                    if let Ok(mut current) = layers.get_mut(entity)
                        && *current != layer
                    {
                        *current = layer.clone();
                    }
                }
                if live.built.as_ref() != Some(&config.warp)
                    && let Some(mesh) = live.mesh
                {
                    commands.entity(mesh).insert(Mesh2d(meshes.add(warp_mesh(&config.warp))));
                    live.built = Some(config.warp.clone());
                }
            }
        }
    }
    // Outputs that were removed (or renamed).
    let gone: Vec<String> = outputs.live.keys().filter(|name| !names.contains(name)).cloned().collect();
    for name in gone {
        if let Some(mut live) = outputs.live.remove(&name) {
            for entity in [live.window.take(), live.camera.take(), live.mesh.take(), live.readback.take().map(|(e, _)| e)].into_iter().flatten().chain(live.handles.drain(..)) {
                commands.entity(entity).try_despawn();
            }
            if let Some(recorder) = live.recorder.take() {
                recorder.finish();
            }
        }
    }
}

/// `Update`, after [`sync_windows`]: the picture of every output that needs
/// one (camera, test card, Spout), and the uniform of its last pass.
#[allow(clippy::too_many_arguments)]
pub fn update_pictures(
    mut commands: Commands,
    frame: Res<FrameCount>,
    mut outputs: ResMut<Outputs>,
    mut assets: ResMut<OutputAssets>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<OutputMaterial>>,
    mut captures: ResMut<CameraCaptures>,
    mut receivers: ResMut<spout::Receivers>,
    cameras: LevelCameras,
) {
    let configs = outputs.file.outputs.clone();
    let calibrating = outputs.calibrating.clone();
    let show = outputs.show;
    for config in &configs {
        let needs = outputs.needs_picture(config);
        let Some(live) = outputs.live.get_mut(&config.name) else { continue };
        if !needs {
            live.picture = None;
            live.error = None;
            continue;
        }
        let canvas = UVec2::new(config.canvas[0], config.canvas[1]).clamp(UVec2::splat(16), UVec2::splat(8192));
        let (picture, size, showing, error) = match &config.source {
            OutputSource::MainCamera | OutputSource::Camera { .. } => {
                let (camera, note) = match &config.source {
                    OutputSource::Camera { name } if !name.trim().is_empty() => match find_camera(&cameras, name) {
                        Some(camera) => (Some(camera), None),
                        None => (main_camera(&cameras), Some(format!("no camera {:?} in this level: showing the main camera", name.trim()))),
                    },
                    _ => (main_camera(&cameras), None),
                };
                match camera.and_then(|c| cameras.get(c).ok()) {
                    Some((entity, name, _, projection)) => {
                        let label = name.map_or_else(|| "camera".to_owned(), |n| n.as_str().to_owned());
                        let image = captures.request(&mut commands, &mut images, &frame, entity, projection, &label, canvas);
                        (Some(image), canvas, label, note)
                    }
                    None => (None, UVec2::ZERO, String::new(), Some("the level has no camera".to_owned())),
                }
            }
            OutputSource::TestPattern => {
                let image = assets.patterns.entry(canvas).or_insert_with(|| images.add(crate::stage::projector::test_pattern(canvas.x, canvas.y))).clone();
                (Some(image), canvas, "test pattern".to_owned(), None)
            }
            OutputSource::Spout { sender } => match receivers.picture(sender, &mut images) {
                Ok((image, size, name)) => (Some(image), size, format!("Spout {name}"), None),
                Err(err) => (None, UVec2::ZERO, String::new(), Some(err)),
            },
        };
        live.picture_size = size;
        live.showing = showing;
        live.error = error;
        if live.picture != picture {
            live.picture = picture.clone();
        }
        let Some(mut material) = live.material.as_ref().and_then(|m| materials.get_mut(m)) else { continue };
        let missing = picture.is_none();
        if let Some(picture) = picture
            && material.picture != picture
        {
            material.picture = picture;
        }
        let r = config.region;
        let [columns, rows] = warp::clamp_grid(config.warp.grid);
        let calibrating = !show && calibrating.as_deref() == Some(config.name.as_str());
        let uniform = OutputUniform {
            region: Vec4::new(r[0].clamp(0.0, 1.0), r[1].clamp(0.0, 1.0), r[2].clamp(0.0, 1.0), r[3].clamp(0.0, 1.0)),
            blend: Vec4::new(config.blend.left, config.blend.right, config.blend.top, config.blend.bottom).clamp(Vec4::ZERO, Vec4::splat(0.5)),
            params: Vec4::new(config.blend.gamma.clamp(0.1, 5.0), config.blend.curve.clamp(0.1, 8.0), config.brightness.clamp(0.0, 10.0), if calibrating { 1.0 } else { 0.0 }),
            grid: Vec4::new(columns as f32, rows as f32, if missing { 1.0 } else { 0.0 }, 0.0),
        };
        if material.output.region != uniform.region || material.output.blend != uniform.blend || material.output.params != uniform.params || material.output.grid != uniform.grid {
            material.output = uniform;
        }
    }
    receivers.forget_unused();
}

/// `Update`: the warp handles on the output being calibrated, dragged with
/// the mouse; arrow keys nudge the selected one (Shift: ×10), Tab picks
/// the next, Ctrl+Z / Ctrl+Y undo and redo, Esc stops calibrating.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn calibrate(
    mut commands: Commands,
    mut outputs: ResMut<Outputs>,
    mut assets: ResMut<OutputAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut colors: ResMut<Assets<ColorMaterial>>,
    real: Res<Time<Real>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    windows: Query<&Window, Without<PrimaryWindow>>,
    mut handle_parts: Query<(&mut Transform, &bevy::sprite_render::MeshMaterial2d<ColorMaterial>), With<OutputHandle>>,
) {
    let now = real.elapsed_secs_f64();
    let target = if outputs.show { None } else { outputs.calibrating.clone() };
    // Handles of outputs that are not being calibrated go away.
    for (name, live) in outputs.live.iter_mut() {
        if Some(name) != target.as_ref() {
            for entity in live.handles.drain(..) {
                commands.entity(entity).try_despawn();
            }
        }
    }
    let Some(name) = target else {
        outputs.drag = None;
        return;
    };
    let Some(config) = outputs.get(&name).cloned() else {
        outputs.calibrating = None;
        return;
    };
    let Some(live) = outputs.live.get(&name) else { return };
    let (Some(window_entity), Some(_)) = (live.window, live.mesh) else { return };
    let Ok(window) = windows.get(window_entity) else { return };
    let size = Vec2::new(window.width().max(1.0), window.height().max(1.0));
    let handles = warp::handles(&config.warp);
    let cursor = window.cursor_position().map(|p| p / size);

    // Mouse.
    if let (Some(mouse), Some(cursor)) = (mouse.as_deref(), cursor) {
        if mouse.just_pressed(MouseButton::Left) {
            let nearest = handles
                .iter()
                .map(|(handle, at)| (*handle, *at, ((*at - cursor) * size).length()))
                .filter(|(.., distance)| *distance <= GRAB_DISTANCE)
                .min_by(|a, b| a.2.total_cmp(&b.2));
            if let Some((handle, at, _)) = nearest {
                outputs.checkpoint();
                outputs.selected = Some(handle);
                outputs.drag = Some(Drag { output: name.clone(), handle, offset: at - cursor });
            }
        }
        if let Some(drag) = outputs.drag.as_ref().filter(|d| d.output == name) {
            let (handle, to) = (drag.handle, cursor + drag.offset);
            if mouse.pressed(MouseButton::Left) {
                if let Some(config) = outputs.get_mut(&name) {
                    warp::move_handle(&mut config.warp, handle, to);
                }
            } else {
                outputs.drag = None;
                outputs.changed(now);
            }
        }
    }
    if mouse.as_deref().is_some_and(|m| !m.pressed(MouseButton::Left)) && outputs.drag.is_some() {
        outputs.drag = None;
        outputs.changed(now);
    }

    // Keyboard, only when the output window has the focus.
    if let Some(keys) = keys.as_deref().filter(|_| window.focused) {
        let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
        let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        if keys.just_pressed(KeyCode::Escape) {
            outputs.calibrating = None;
            outputs.drag = None;
            return;
        }
        if ctrl && keys.just_pressed(KeyCode::KeyZ) {
            outputs.undo(shift, now);
        } else if ctrl && keys.just_pressed(KeyCode::KeyY) {
            outputs.undo(true, now);
        }
        if keys.just_pressed(KeyCode::Tab) && !handles.is_empty() {
            let index = outputs.selected.and_then(|s| handles.iter().position(|(h, _)| *h == s));
            let next = match (index, shift) {
                (None, _) => 0,
                (Some(i), false) => (i + 1) % handles.len(),
                (Some(i), true) => (i + handles.len() - 1) % handles.len(),
            };
            outputs.selected = Some(handles[next].0);
        }
        let step = if shift { 10.0 } else { 1.0 };
        let mut nudge = Vec2::ZERO;
        for (key, direction) in [(KeyCode::ArrowLeft, -Vec2::X), (KeyCode::ArrowRight, Vec2::X), (KeyCode::ArrowUp, -Vec2::Y), (KeyCode::ArrowDown, Vec2::Y)] {
            if keys.just_pressed(key) {
                nudge += direction * step;
            }
        }
        if nudge != Vec2::ZERO
            && let Some(selected) = outputs.selected
            && let Some((_, at)) = handles.iter().find(|(h, _)| *h == selected)
        {
            outputs.checkpoint();
            let to = *at + nudge / size;
            if let Some(config) = outputs.get_mut(&name) {
                warp::move_handle(&mut config.warp, selected, to);
            }
            outputs.changed(now);
        }
    }

    // Draw the handles where they are now.
    let Some(config) = outputs.get(&name).cloned() else { return };
    let handles = warp::handles(&config.warp);
    let selected = outputs.selected;
    let dragging = outputs.drag.as_ref().map(|d| d.handle);
    let slot = outputs.file.outputs.iter().position(|o| o.name == name).unwrap_or(0);
    let hovered = cursor.and_then(|cursor| handles.iter().filter(|(_, at)| ((*at - cursor) * size).length() <= GRAB_DISTANCE).min_by(|a, b| (a.1 - cursor).length().total_cmp(&(b.1 - cursor).length())).map(|(h, _)| *h));
    let Some(live) = outputs.live.get_mut(&name) else { return };
    if live.handles.len() != handles.len() {
        for entity in live.handles.drain(..) {
            commands.entity(entity).try_despawn();
        }
        let mesh = assets.handle_mesh.get_or_insert_with(|| meshes.add(Annulus::new(0.62, 1.0))).clone();
        for _ in &handles {
            let material = colors.add(ColorMaterial::from(Color::WHITE));
            live.handles.push(
                commands
                    .spawn((Mesh2d(mesh.clone()), bevy::sprite_render::MeshMaterial2d(material), Transform::default(), RenderLayers::layer(FIRST_LAYER + slot), OutputHandle, OutputPart { output: name.clone() }, oxide_remote::EditorOnly))
                    .id(),
            );
        }
        return;
    }
    for ((handle, at), entity) in handles.iter().zip(&live.handles) {
        let Ok((mut transform, material)) = handle_parts.get_mut(*entity) else { continue };
        let big = Some(*handle) == dragging || Some(*handle) == hovered;
        let radius = if big { HANDLE_RADIUS * 1.4 } else { HANDLE_RADIUS };
        *transform = Transform::from_xyz(at.x - 0.5, 0.5 - at.y, 1.0).with_scale(Vec3::new(radius / size.x, radius / size.y, 1.0));
        let color = match handle {
            _ if Some(*handle) == selected => Color::WHITE,
            WarpHandle::Corner(_) => Color::srgb(1.0, 0.62, 0.2),
            WarpHandle::Point(..) => Color::srgb(0.3, 0.85, 1.0),
        };
        if let Some(mut material) = colors.get_mut(&material.0)
            && material.color != color
        {
            material.color = color;
        }
    }
}

/// A warp handle drawn on an output.
#[derive(Component)]
pub struct OutputHandle;

/// `Update`: Spout senders and recorders get the picture of their output,
/// read back from the GPU (see "Phase 4 decisions" for the cost).
pub fn feed_readbacks(mut commands: Commands, mut outputs: ResMut<Outputs>) {
    let configs = outputs.file.outputs.clone();
    for config in &configs {
        let Some(live) = outputs.live.get_mut(&config.name) else { continue };
        let spout_name = config.spout.trim();
        let wants_spout = config.enabled && !spout_name.is_empty();
        // Spout sender: made, renamed, dropped.
        match (&live.spout, wants_spout) {
            (Some(sender), true) if sender.name() == spout_name => {}
            (_, true) => {
                live.spout = None;
                match spout::Sender::new(spout_name) {
                    Ok(sender) => live.spout = Some(sender),
                    Err(err) => live.error = Some(format!("Spout: {err}")),
                }
            }
            (Some(_), false) => live.spout = None,
            (None, false) => {}
        }
        let wants = (live.spout.is_some() || live.recorder.is_some()) && live.picture.is_some();
        let picture = live.picture.clone().filter(|_| wants);
        match (&live.readback, picture) {
            (Some((_, current)), Some(picture)) if *current == picture => {}
            (current, Some(picture)) => {
                if let Some((entity, _)) = current {
                    commands.entity(*entity).try_despawn();
                }
                let entity = commands.spawn((Readback::texture(picture.clone()), OutputReadback { output: config.name.clone() }, Name::new(format!("Readback of {}", config.name)))).id();
                live.readback = Some((entity, picture));
            }
            (Some((entity, _)), None) => {
                commands.entity(*entity).try_despawn();
                live.readback = None;
            }
            (None, None) => {}
        }
    }
}

/// A picture read back from the GPU: cut to the output's region and handed
/// to its Spout sender and recorder.
pub fn on_readback(event: On<ReadbackComplete>, parts: Query<&OutputReadback>, mut outputs: ResMut<Outputs>, real: Res<Time<Real>>) {
    let Ok(part) = parts.get(event.entity) else { return };
    let Some(config) = outputs.get(&part.output).cloned() else { return };
    let Some(live) = outputs.live.get_mut(&part.output) else { return };
    let size = live.picture_size;
    if size.x == 0 || size.y == 0 {
        return;
    }
    let Some(frame) = crop(&event.data, size, config.region) else { return };
    let now = real.elapsed_secs_f64();
    if let Some(sender) = live.spout.as_mut() {
        sender.send(frame.clone());
    }
    if let Some(recorder) = live.recorder.as_mut() {
        recorder.push(frame, now);
    }
}

/// A frame of an output's picture, tightly packed RGBA8 (sRGB).
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: std::sync::Arc<Vec<u8>>,
}

/// Cuts the region out of a texture read back with rows aligned to 256
/// bytes. Sizes are rounded to even numbers (video encoders want them).
pub fn crop(data: &[u8], size: UVec2, region: [f32; 4]) -> Option<Frame> {
    let row_bytes = size.x as usize * 4;
    let stride = row_bytes.div_ceil(256) * 256;
    let stride = if data.len() >= stride * size.y as usize { stride } else { row_bytes };
    if data.len() < stride * (size.y as usize - 1) + row_bytes {
        return None;
    }
    let x0 = ((region[0].clamp(0.0, 1.0) * size.x as f32).round() as u32).min(size.x - 1);
    let y0 = ((region[1].clamp(0.0, 1.0) * size.y as f32).round() as u32).min(size.y - 1);
    let width = (((region[2].clamp(0.0, 1.0) * size.x as f32).round() as u32).min(size.x - x0) & !1).max(2);
    let height = (((region[3].clamp(0.0, 1.0) * size.y as f32).round() as u32).min(size.y - y0) & !1).max(2);
    if x0 + width > size.x || y0 + height > size.y {
        return None;
    }
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for row in y0..y0 + height {
        let start = row as usize * stride + x0 as usize * 4;
        rgba.extend_from_slice(&data[start..start + width as usize * 4]);
    }
    Some(Frame { width, height, rgba: std::sync::Arc::new(rgba) })
}

/// `Last`: the outputs file is written half a second after the last change,
/// and read again when someone else changed it.
pub fn save_and_reload(mut outputs: ResMut<Outputs>, real: Res<Time<Real>>) {
    let now = real.elapsed_secs_f64();
    if let Some(at) = outputs.dirty_at
        && now - at > 0.5
        && outputs.drag.is_none()
    {
        outputs.dirty_at = None;
        outputs.save();
        return;
    }
    if outputs.dirty_at.is_none() && now - outputs.last_check > 2.0 {
        outputs.last_check = now;
        if let Some(path) = outputs.path() {
            let time = modified(&path);
            if time != outputs.file_time {
                info!("{} changed on disk: read again", path.display());
                outputs.load();
            }
        }
    }
}

/// `Startup`: shader, and show mode from the command line (`--oxide-show`).
pub fn startup(server: Option<Res<AssetServer>>, mut assets: ResMut<OutputAssets>, mut outputs: ResMut<Outputs>) {
    if let Some(server) = server {
        assets.shader = Some(server.load(SHADER_PATH));
    }
    if oxide_protocol::LaunchArgs::from_env().show {
        info!("show mode: the outputs open on their monitors");
        outputs.set_show(true);
    }
}

/// `Update`: in the editor, show mode ends with Play (Stop, Esc).
pub fn follow_play(editor: Option<Res<oxide_remote::editor::EditorState>>, mut outputs: ResMut<Outputs>, mut was_playing: Local<bool>) {
    let playing = editor.is_some_and(|e| e.playing);
    if *was_playing && !playing && outputs.show {
        info!("Play stopped: show mode ends");
        outputs.set_show(false);
    }
    *was_playing = playing;
}

/// Recordings end when the game stops.
pub fn finish_recordings(mut exits: MessageReader<AppExit>, mut outputs: ResMut<Outputs>) {
    if exits.read().next().is_some() {
        for live in outputs.live.values_mut() {
            if let Some(recorder) = live.recorder.take() {
                live.last_recording = recorder.finish();
            }
        }
    }
}

/// The outputs: windows, warp and blend, Spout, recording, show mode.
pub struct OutputsPlugin;

impl Plugin for OutputsPlugin {
    fn build(&self, app: &mut App) {
        // `embedded://oxide_live/outputs/output.wesl`
        bevy::asset::embedded_asset!(app, "output.wesl");
        app.init_resource::<Outputs>()
            .init_resource::<OutputAssets>()
            .init_resource::<spout::Receivers>()
            .add_plugins(Material2dPlugin::<OutputMaterial>::default())
            .add_systems(Startup, startup)
            .add_systems(
                Update,
                (follow_play, sync_windows, update_pictures, calibrate, feed_readbacks)
                    .chain()
                    .after(crate::patches::run_patches)
                    .before(crate::capture::maintain_captures),
            )
            .add_systems(Last, (save_and_reload, finish_recordings))
            .add_observer(on_readback);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_systems_have_valid_access() {
        let mut world = World::new();
        IntoSystem::into_system(follow_play).initialize(&mut world);
        IntoSystem::into_system(sync_windows).initialize(&mut world);
        IntoSystem::into_system(update_pictures).initialize(&mut world);
        IntoSystem::into_system(calibrate).initialize(&mut world);
        IntoSystem::into_system(feed_readbacks).initialize(&mut world);
        IntoSystem::into_system(save_and_reload).initialize(&mut world);
        IntoSystem::into_system(startup).initialize(&mut world);
        IntoSystem::into_system(finish_recordings).initialize(&mut world);
    }

    #[test]
    fn crop_takes_the_region_without_padding() {
        // 3 × 2 pixels, rows padded to 256 bytes.
        let mut data = vec![0u8; 256 * 2];
        for y in 0..2 {
            for x in 0..3 {
                data[y * 256 + x * 4] = (y * 10 + x) as u8;
            }
        }
        let frame = crop(&data, UVec2::new(3, 2), [0.0, 0.0, 1.0, 1.0]).unwrap();
        // Rounded down to even sizes.
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(frame.rgba[0], 0);
        assert_eq!(frame.rgba[4], 1);
        assert_eq!(frame.rgba[8], 10);
        let right = crop(&data, UVec2::new(3, 2), [0.34, 0.0, 0.66, 1.0]).unwrap();
        assert_eq!(right.rgba[0], 1);
    }

    #[test]
    fn names_stay_unique_and_undo_works() {
        let mut outputs = Outputs::default();
        outputs.file.outputs = vec![OutputConfig::default(), OutputConfig::default()];
        outputs.fix_names();
        assert_eq!(outputs.file.outputs[0].name, "Output 1");
        assert_eq!(outputs.file.outputs[1].name, "Output 2");
        assert_eq!(outputs.free_name("Output 1"), "Output 3");
        outputs.checkpoint();
        outputs.file.outputs[0].brightness = 0.5;
        assert!(outputs.can_undo());
        assert!(outputs.undo(false, 0.0));
        assert_eq!(outputs.file.outputs[0].brightness, 1.0);
        assert!(outputs.undo(true, 0.0));
        assert_eq!(outputs.file.outputs[0].brightness, 0.5);
    }

    /// The setup of `games/live_demo` follows the format (there is no
    /// migration: a change of the format changes this file too).
    #[test]
    fn live_demo_outputs_read() {
        let text = include_str!("../../../../games/live_demo/Content/live/outputs.ron");
        let file: OutputsFile = ron::from_str(text).expect("live_demo outputs.ron");
        assert_eq!(file.outputs.len(), 2);
        assert!(matches!(&file.outputs[1].window, OutputWindow::Window { x: 690, monitor, .. } if monitor.is_primary()));
        assert_eq!(file.outputs[1].region, [0.45, 0.0, 0.55, 1.0]);
    }
}
