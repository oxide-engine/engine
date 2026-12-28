//! Simulated laser projectors.
//!
//! A [`LaserProjector`] draws a frame of points (a closed path the mirrors
//! run through many times a second) from one of three sources: a shape or
//! text of its own ([`pattern`]), an ILDA file of the Content ([`ilda`]) or
//! frames from the network (OSC `/laser/<name>`, `live.laser.frame`). The
//! frame goes through the simulated galvos and the safety rules ([`sim`]),
//! then every lit point becomes a beam: cast against the stage, cut or
//! dimmed by [`LaserZone`]s, drawn as a line in the haze with a hit point
//! where it lands, and a thin sheet between neighbouring beams (what the eye
//! sees of a fast scan).
//!
//! Safety comes first, the same for the simulation and the real outputs to
//! come: [`LaserSafety`] starts disarmed in every game and at every Play and
//! Stop, a person arms it explicitly (Live panel, `live.laser.arm`), the
//! emergency stop (F12 or Pause, the Live panel, `live.laser.stop`) blanks
//! everything until the next arm, and a frame that would leave the beam on
//! one spot, a hitch of the game or a network source that stopped sending
//! blank the laser at once.

pub mod ilda;
pub mod pattern;
pub mod sim;

use std::path::PathBuf;
// The date of a file is of the standard library.
use std::time::SystemTime;

use oxide_platform::time::Instant;

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::picking::mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility};
use bevy::prelude::*;
use bevy::transform::helper::TransformHelper;
use oxide_protocol::stage::LaserSafetyState;
use oxide_remote::EditorOnly;
use oxide_remote::editor::EditorState;

pub use pattern::LaserShape;

use super::fixture::StageMeshes;
use super::{StageContent, StageOverrides, StagePart, StageRoot, StageSettings, part, spawn_root};

/// A point of a laser frame: `x`, `y` in the scan field (-1..1, +Y up),
/// linear colour 0..1 (black = blanked).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct LaserPoint {
    pub x: f32,
    pub y: f32,
    pub color: [f32; 3],
}

impl LaserPoint {
    pub fn is_lit(&self) -> bool {
        self.color.iter().any(|c| *c > 1e-3)
    }
}

/// Where the frames of a laser come from.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum LaserSource {
    /// `shape` (and `text`), drawn by the engine.
    #[default]
    Pattern,
    /// `ilda`, an ILDA file (`.ild`) of the Content, played at `ilda_fps`.
    Ilda,
    /// Frames from OSC (`/laser/<name> x y r g b …`) or `live.laser.frame`.
    Network,
}

/// A laser projector. The scan field is centred on the device's -Z, +Y up.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility, LaserRuntime)]
pub struct LaserProjector {
    pub source: LaserSource,
    pub shape: LaserShape,
    /// What the `Text` shape writes.
    pub text: String,
    /// How many beams the `Beams` shape has.
    pub beams: u32,
    /// Content path of the ILDA file.
    pub ilda: String,
    pub ilda_fps: f32,
    pub color: Color,
    /// Output power, 0..1 of the projector's maximum.
    pub power: f32,
    /// Size of the drawing, a fraction of the scan field.
    pub size: f32,
    /// Rotation of the drawing, in degrees.
    pub rotation: f32,
    /// Offset of the drawing in the scan field (-1..1).
    pub x: f32,
    pub y: f32,
    /// Animation speed of the shapes, in turns per second.
    pub speed: f32,
    /// Points in a frame drawn by the engine.
    pub points: u32,
    /// The full scan angle of the galvos, in degrees.
    pub scan_angle: f32,
    /// Points per second the galvos are rated for.
    pub pps: f32,
    /// How visible the beams are in haze (0: only the hit points).
    pub beam: f32,
    /// How far a beam goes when it hits nothing, in metres.
    pub range: f32,
}

impl Default for LaserProjector {
    fn default() -> Self {
        Self {
            source: LaserSource::Pattern,
            shape: LaserShape::Circle,
            text: "OXIDE".into(),
            beams: 8,
            ilda: String::new(),
            ilda_fps: 30.0,
            color: Color::linear_rgb(0.0, 1.0, 0.1),
            power: 0.5,
            size: 0.5,
            rotation: 0.0,
            x: 0.0,
            y: 0.0,
            speed: 0.25,
            points: 600,
            scan_angle: 40.0,
            pps: 30000.0,
            beam: 1.0,
            range: 40.0,
        }
    }
}

/// What a zone does to the beams that cross it.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[reflect(Default, Clone, PartialEq)]
pub enum ZoneKind {
    /// No beam may cross it (the audience): a beam that would is blanked.
    #[default]
    Forbidden,
    /// Beams that cross it are dimmed to `max_power`.
    Limit,
}

/// A box of the stage (the unit cube of its transform) with a laser rule.
#[derive(Component, Reflect, Clone, PartialEq, Debug)]
#[reflect(Component, Default, Clone, PartialEq)]
#[require(Transform, Visibility)]
pub struct LaserZone {
    pub kind: ZoneKind,
    /// For `Limit`: the highest power inside, 0..1.
    pub max_power: f32,
}

impl Default for LaserZone {
    fn default() -> Self {
        Self { kind: ZoneKind::Forbidden, max_power: 0.1 }
    }
}

/// One beam of a laser this frame, in world space.
#[derive(Clone, Copy, Debug)]
pub struct Beam {
    pub end: Vec3,
    pub color: [f32; 3],
    pub hit: bool,
    /// The previous beam is its neighbour on the path (no blanking between):
    /// the sheet between them is lit.
    pub joined: bool,
}

struct IldaCache {
    path: PathBuf,
    modified: Option<SystemTime>,
    checked: Instant,
    frames: Result<Vec<ilda::IldaFrame>, String>,
}

/// What a laser does this frame (not saved).
#[derive(Component, Default)]
pub struct LaserRuntime {
    /// `pattern circle`, `ilda <path>`, `network`.
    pub source: String,
    /// The frame from the source, in the scan field.
    pub target: Vec<LaserPoint>,
    /// Where the simulated galvos put each point (empty when blanked).
    pub scan: Vec<LaserPoint>,
    pub origin: Vec3,
    pub beams: Vec<Beam>,
    pub refresh_hz: f32,
    pub galvo_error: f32,
    pub cut_by_zones: u32,
    pub limited_by_zones: u32,
    pub power: f32,
    pub warnings: Vec<String>,
    pub emitting: bool,
    pub error: Option<String>,
    /// A frame from `live.laser.frame`.
    pub network: Option<(Vec<LaserPoint>, Instant)>,
    phase: f32,
    clock: f32,
    ilda: Option<IldaCache>,
}

/// Laser safety: shared by every laser.
#[derive(Resource, Default, Debug)]
pub struct LaserSafety {
    pub armed: bool,
    /// The emergency stop was pressed and nobody armed since.
    pub stopped: bool,
    /// Why the lasers were disarmed last (emergency stop, Play started…).
    pub last_reason: Option<String>,
    play: Option<(bool, u64)>,
}

impl LaserSafety {
    pub fn arm(&mut self, armed: bool) {
        self.armed = armed;
        if armed {
            self.stopped = false;
            self.last_reason = None;
        } else {
            self.last_reason = Some("disarmed".into());
        }
    }

    /// Emergency stop: every laser blanks until the next arm.
    pub fn emergency_stop(&mut self, why: &str) {
        if !self.stopped {
            warn!("laser emergency stop: {why}");
        }
        self.armed = false;
        self.stopped = true;
        self.last_reason = Some(format!("emergency stop ({why})"));
    }

    pub fn state(&self) -> LaserSafetyState {
        let reason = if self.armed { None } else { Some(self.last_reason.clone().unwrap_or_else(|| "not armed".into())) };
        LaserSafetyState { armed: self.armed, stopped: self.stopped, reason }
    }
}

/// Seconds after which a network source that stopped sending is blanked.
pub const NETWORK_TIMEOUT: f32 = 0.25;
/// A frame of the game longer than this blanks every laser for that frame:
/// a real projector would hold the mirrors still with the beam on.
pub const HITCH_SECONDS: f32 = 0.1;
/// Beams cast per laser and per frame, at most.
pub const MAX_BEAMS: usize = 192;

/// `Update`: the emergency stop keys, and disarm at every Play and Stop.
pub fn safety_inputs(keys: Option<Res<ButtonInput<KeyCode>>>, editor: Option<Res<EditorState>>, mut safety: ResMut<LaserSafety>) {
    if let Some(keys) = keys
        && keys.any_just_pressed([KeyCode::F12, KeyCode::Pause])
    {
        safety.emergency_stop("key");
    }
    let play = editor.map(|e| (e.playing, e.play_revision));
    if safety.play.is_some() && safety.play != play {
        if safety.armed {
            info!("lasers disarmed: Play started or stopped");
        }
        safety.armed = false;
        safety.last_reason = Some("Play started or stopped".into());
    }
    safety.play = play;
}

fn linear(color: Color) -> [f32; 3] {
    let c = color.to_linear();
    [c.red, c.green, c.blue]
}

fn network_points(values: &[f32]) -> Vec<LaserPoint> {
    values.chunks_exact(5).map(|v| LaserPoint { x: v[0], y: v[1], color: [v[2], v[3], v[4]] }).collect()
}

/// `Update`: the frame of every laser, through the galvos and the safety.
#[allow(clippy::type_complexity)]
pub fn build_frames(
    time: Res<Time>,
    real: Res<Time<Real>>,
    content: Res<StageContent>,
    safety: Res<LaserSafety>,
    controllers: Option<Res<crate::controllers::Controllers>>,
    mut lasers: Query<(&LaserProjector, Option<&Name>, Option<&StageOverrides>, &mut LaserRuntime)>,
) {
    let dt = time.delta_secs().min(0.1);
    let hitch = real.delta_secs() > HITCH_SECONDS;
    let now = time.elapsed_secs_f64();
    for (laser, name, overrides, mut runtime) in &mut lasers {
        let runtime = &mut *runtime;
        let o = |attribute: &str| overrides.and_then(|o| o.scalar(attribute));
        let speed = o("speed").unwrap_or(laser.speed);
        runtime.phase = (runtime.phase + speed * dt).rem_euclid(1.0);
        runtime.clock += dt;
        runtime.warnings.clear();
        runtime.error = None;
        let power = o("power").unwrap_or(laser.power).clamp(0.0, 1.0);
        let color = overrides.and_then(|o| o.rgb("color")).unwrap_or_else(|| linear(laser.color)).map(|c| c.clamp(0.0, 1.0));
        let mut fresh = true;
        let frame: Vec<LaserPoint> = match laser.source {
            LaserSource::Pattern => {
                let shape = o("shape").map(LaserShape::from_index).unwrap_or(laser.shape);
                let beams = o("beams").map_or(laser.beams, |v| v.round().max(1.0) as u32).clamp(1, 64);
                runtime.source = format!("pattern {}", shape.key());
                let strokes = pattern::shape_strokes(shape, &laser.text, runtime.phase, beams);
                pattern::strokes_to_points(&strokes, laser.points.clamp(16, 20000), color)
            }
            LaserSource::Ilda => {
                runtime.source = format!("ilda {}", laser.ilda.trim());
                let frames = load_ilda(&content, &laser.ilda, &mut runtime.ilda);
                match frames {
                    Ok(frames) if !frames.is_empty() => {
                        let index = (runtime.clock * laser.ilda_fps.max(0.1)) as usize % frames.len();
                        frames[index].points.clone()
                    }
                    Ok(_) => {
                        runtime.error = Some("the ILDA file has no frames".into());
                        Vec::new()
                    }
                    Err(err) => {
                        runtime.error = Some(err);
                        Vec::new()
                    }
                }
            }
            LaserSource::Network => {
                runtime.source = "network".into();
                let label = name.map(|n| n.as_str()).unwrap_or_default();
                let osc = controllers.as_ref().and_then(|c| c.laser_frames.get(label)).map(|(values, at)| (network_points(values), (now - at).max(0.0) as f32));
                let api = runtime.network.as_ref().map(|(points, at)| (points.clone(), at.elapsed().as_secs_f32()));
                let newest = match (osc, api) {
                    (Some(a), Some(b)) => Some(if a.1 <= b.1 { a } else { b }),
                    (a, b) => a.or(b),
                };
                match newest {
                    Some((points, age)) => {
                        if age > NETWORK_TIMEOUT {
                            fresh = false;
                            runtime.warnings.push(format!("no frame from the network for {age:.1} s: blanked"));
                        }
                        points
                    }
                    None => {
                        fresh = false;
                        runtime.error = Some(format!("waiting for frames: OSC /laser/{label} or live.laser.frame"));
                        Vec::new()
                    }
                }
            }
        };
        // Size, rotation and offset, then power; the galvos stop at the edge
        // of the field.
        let size = o("size").unwrap_or(laser.size).clamp(0.0, 1.0);
        let (sin, cos) = o("rotation").unwrap_or(laser.rotation).to_radians().sin_cos();
        let offset = Vec2::new(o("x").unwrap_or(laser.x), o("y").unwrap_or(laser.y));
        let mut clipped = false;
        let target: Vec<LaserPoint> = frame
            .iter()
            .map(|p| {
                let v = Vec2::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos) * size + offset;
                let c = v.clamp(Vec2::NEG_ONE, Vec2::ONE);
                clipped |= c != v && p.is_lit();
                LaserPoint { x: c.x, y: c.y, color: p.color.map(|v| (v * power).clamp(0.0, 1.0)) }
            })
            .collect();
        if clipped {
            runtime.warnings.push("the drawing goes past the scan angle: clipped at the edge".into());
        }
        let scan = sim::scan(&target, sim::Galvo { pps: laser.pps });
        runtime.refresh_hz = scan.refresh_hz;
        runtime.galvo_error = scan.error;
        if !target.is_empty() && scan.refresh_hz < sim::MIN_REFRESH_HZ {
            runtime.warnings.push(format!("flicker: {:.0} redraws a second (under {:.0}); use fewer points", scan.refresh_hz, sim::MIN_REFRESH_HZ));
        }
        if scan.error > sim::MAX_ERROR {
            runtime.warnings.push(format!("galvos too slow for this frame: corners rounded ({:.1}% of the field)", scan.error * 100.0));
        }
        let lit = target.iter().any(LaserPoint::is_lit);
        let still = lit && sim::lit_extent(&scan.points) < sim::MIN_SCAN;
        if still {
            runtime.warnings.push("the beam would stay on one spot: blanked".into());
        }
        if hitch && lit {
            runtime.warnings.push("the game hitched: blanked for a frame".into());
        }
        runtime.emitting = safety.armed && !safety.stopped && lit && !still && !hitch && fresh && power > 0.0;
        runtime.scan = if runtime.emitting { scan.points } else { Vec::new() };
        runtime.target = target;
    }
}

fn load_ilda<'a>(content: &StageContent, relative: &str, cache: &'a mut Option<IldaCache>) -> Result<&'a [ilda::IldaFrame], String> {
    let Some(path) = content.path(relative) else {
        return Err(if relative.trim().is_empty() { "choose an ILDA file".into() } else { "no project Content".into() });
    };
    let stale = match cache.as_ref() {
        Some(c) if c.path == path => c.checked.elapsed().as_secs_f32() > 1.0 && std::fs::metadata(&path).and_then(|m| m.modified()).ok() != c.modified,
        _ => true,
    };
    if stale {
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        let frames = std::fs::read(&path).map_err(|err| format!("{relative}: {err}")).and_then(|bytes| ilda::parse(&bytes).map_err(|err| format!("{relative}: {err}")));
        if let Err(err) = &frames {
            warn!("laser: {err}");
        }
        *cache = Some(IldaCache { path, modified, checked: Instant::now(), frames });
    } else if let Some(c) = cache.as_mut()
        && c.checked.elapsed().as_secs_f32() > 1.0
    {
        c.checked = Instant::now();
    }
    match &cache.as_ref().expect("just filled").frames {
        Ok(frames) => Ok(frames),
        Err(err) => Err(err.clone()),
    }
}

/// The direction of a point of the scan field, in the laser's space: it looks
/// along -Z like a camera, with its right along -X.
pub fn field_direction(x: f32, y: f32, scan_angle: f32) -> Vec3 {
    let half = (scan_angle.clamp(1.0, 120.0) * 0.5).to_radians();
    Vec3::new(-(x * half).tan(), (y * half).tan(), -1.0).normalize()
}

/// `Update`: casts the beams against the stage and applies the zones.
pub fn project_lasers(
    mut ray_cast: MeshRayCast,
    helper: TransformHelper,
    mut lasers: Query<(Entity, &LaserProjector, &mut LaserRuntime)>,
    zones: Query<(&LaserZone, &GlobalTransform)>,
    ignored: Query<(), Or<(With<StagePart>, With<EditorOnly>)>>,
) {
    let zones: Vec<sim::Zone> = zones
        .iter()
        .map(|(zone, global)| sim::Zone {
            local_from_world: global.affine().inverse(),
            max_power: match zone.kind {
                ZoneKind::Forbidden => None,
                ZoneKind::Limit => Some(zone.max_power.clamp(0.0, 1.0)),
            },
        })
        .collect();
    let filter = |entity: Entity| !ignored.contains(entity);
    let settings = MeshRayCastSettings::default().with_visibility(RayCastVisibility::VisibleInView).with_filter(&filter).always_early_exit();
    for (entity, laser, mut runtime) in &mut lasers {
        let runtime = &mut *runtime;
        runtime.beams.clear();
        runtime.cut_by_zones = 0;
        runtime.limited_by_zones = 0;
        runtime.power = 0.0;
        let Ok(global) = helper.compute_global_transform(entity) else { continue };
        let origin = global.translation();
        runtime.origin = origin;
        if !runtime.emitting {
            continue;
        }
        let lit = runtime.scan.iter().filter(|p| p.is_lit()).count();
        let step = lit.div_ceil(MAX_BEAMS).max(1);
        let range = laser.range.max(0.5);
        let mut seen = 0usize;
        let mut gap = true;
        for point in &runtime.scan {
            if !point.is_lit() {
                gap = true;
                continue;
            }
            seen += 1;
            if (seen - 1) % step != 0 {
                continue;
            }
            let local = field_direction(point.x, point.y, laser.scan_angle);
            let Ok(direction) = Dir3::new(global.affine().transform_vector3(local)) else { continue };
            let ray = Ray3d::new(origin, direction);
            let hit = ray_cast.cast_ray(ray, &settings).first().map(|(_, hit)| hit.distance).filter(|d| *d < range);
            let end = origin + *direction * hit.unwrap_or(range);
            let (color, verdict) = sim::guard(&zones, origin, end, point.color);
            match verdict {
                sim::Verdict::Cut => runtime.cut_by_zones += step as u32,
                sim::Verdict::Limited => runtime.limited_by_zones += step as u32,
                sim::Verdict::Clear => {}
            }
            let joined = !gap && verdict != sim::Verdict::Cut;
            gap = verdict == sim::Verdict::Cut;
            if verdict == sim::Verdict::Cut {
                continue;
            }
            runtime.power = runtime.power.max(color.iter().copied().fold(0.0, f32::max));
            runtime.beams.push(Beam { end, color, hit: hit.is_some(), joined });
        }
    }
}

/// The parts of a laser.
#[derive(Component)]
pub struct LaserRig {
    root: Entity,
    beams: Entity,
    mesh: Handle<Mesh>,
    aperture: Handle<StandardMaterial>,
}

/// Makes the parts of the lasers and draws their beams.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn draw_lasers(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut stage_meshes: ResMut<StageMeshes>,
    settings: Option<Res<StageSettings>>,
    lasers: Query<(Entity, &LaserProjector, &LaserRuntime, Option<&LaserRig>, Option<&Name>)>,
    roots: Query<(), With<StageRoot>>,
    cameras: Query<(&Camera, &GlobalTransform), (With<Camera3d>, Without<crate::capture::CaptureCamera>)>,
    helper: TransformHelper,
    mut visibility: Query<&mut Visibility, Without<LaserProjector>>,
) {
    let haze = settings.map_or(1.0, |s| s.haze.max(0.0));
    let eye = cameras.iter().filter(|(camera, _)| camera.is_active).max_by_key(|(camera, _)| camera.order).map(|(_, global)| global.translation());
    for (entity, laser, runtime, rig, name) in &lasers {
        let Some(rig) = rig.filter(|rig| roots.contains(rig.root)) else {
            let set = stage_meshes.get(&mut meshes);
            let label = name.map(|n| n.as_str().to_owned()).unwrap_or_else(|| "Laser".into());
            let root = spawn_root(&mut commands, entity, &label);
            let body = materials.add(StandardMaterial { base_color: Color::srgb(0.07, 0.07, 0.08), perceptual_roughness: 0.4, metallic: 0.4, ..default() });
            commands.spawn((Mesh3d(set.box_body.clone()), MeshMaterial3d(body), Transform::from_xyz(0.0, 0.0, 0.14).with_scale(Vec3::new(0.26, 0.14, 0.3)), part(entity), ChildOf(root)));
            let aperture = materials.add(StandardMaterial { base_color: Color::BLACK, ..default() });
            commands.spawn((Mesh3d(set.quad.clone()), MeshMaterial3d(aperture.clone()), Transform::from_xyz(0.0, 0.0, -0.011).with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2)).with_scale(Vec3::new(1.0, 0.04, 0.08)), part(entity), ChildOf(root)));
            let mesh = meshes.add(empty_mesh());
            let material = materials.add(StandardMaterial { base_color: Color::WHITE, unlit: true, alpha_mode: AlphaMode::Add, double_sided: true, cull_mode: None, fog_enabled: true, ..default() });
            let beams = commands
                .spawn((Mesh3d(mesh.clone()), MeshMaterial3d(material), Transform::default(), Visibility::Hidden, NoFrustumCulling, NotShadowCaster, NotShadowReceiver, part(entity), ChildOf(root)))
                .id();
            commands.entity(entity).insert(LaserRig { root, beams, mesh, aperture });
            continue;
        };
        let lit = runtime.emitting && !runtime.beams.is_empty();
        if let Some(mut aperture) = materials.get_mut(&rig.aperture) {
            let glow = if lit {
                let n = runtime.beams.len() as f32;
                let sum = runtime.beams.iter().fold(Vec3::ZERO, |acc, b| acc + Vec3::from_array(b.color));
                sum / n * 800.0
            } else {
                Vec3::ZERO
            };
            aperture.emissive = LinearRgba::rgb(glow.x, glow.y, glow.z);
        }
        if let Ok(mut shown) = visibility.get_mut(rig.beams) {
            let wanted = if lit { Visibility::Inherited } else { Visibility::Hidden };
            if *shown != wanted {
                *shown = wanted;
            }
        }
        if !lit {
            continue;
        }
        let Ok(global) = helper.compute_global_transform(entity) else { continue };
        let local_from_world = global.affine().inverse();
        let eye = eye.unwrap_or(runtime.origin + Vec3::Z * 2.0);
        // Unlit and additive, outside the camera's exposure: 1 is display
        // white, so a beam at 3 blooms without washing the frame out.
        let strength = laser.beam.max(0.0) * haze * 3.0;
        let mesh = beam_geometry(runtime.origin, &runtime.beams, eye, strength, |p| local_from_world.transform_point3(p));
        if let Some(mut slot) = meshes.get_mut(&rig.mesh) {
            *slot = mesh;
        }
    }
}

fn empty_mesh() -> Mesh {
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32; 3]; 3])
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0f32, 1.0, 0.0]; 3])
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, vec![[0.0f32; 4]; 3])
        .with_inserted_indices(Indices::U32(vec![0, 1, 2]))
}

/// The beams as camera-facing strips, the sheets between neighbours and
/// the hit points, in the space `to_local` maps world points into.
pub fn beam_geometry(origin: Vec3, beams: &[Beam], eye: Vec3, strength: f32, to_local: impl Fn(Vec3) -> Vec3) -> Mesh {
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut colors: Vec<[f32; 4]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut quad = |corners: [Vec3; 4], tints: [[f32; 3]; 4]| {
        let first = positions.len() as u32;
        for (corner, tint) in corners.into_iter().zip(tints) {
            positions.push(to_local(corner).to_array());
            colors.push([tint[0], tint[1], tint[2], 1.0]);
        }
        indices.extend_from_slice(&[first, first + 1, first + 2, first, first + 2, first + 3]);
    };
    let scale = |c: [f32; 3], k: f32| c.map(|v| v * k);
    for (i, beam) in beams.iter().enumerate() {
        let axis = beam.end - origin;
        let length = axis.length();
        if length < 1e-3 {
            continue;
        }
        let middle = origin + axis * 0.5;
        let side = axis.cross(eye - middle).normalize_or_zero();
        // A beam is a few millimetres wide; it looks wider far away in haze.
        let (near, far) = (0.004, 0.004 + length * 0.0015);
        let bright = scale(beam.color, strength);
        let dim = scale(beam.color, strength * 0.35);
        quad([origin - side * near, origin + side * near, beam.end + side * far, beam.end - side * far], [bright, bright, dim, dim]);
        // The sheet between this beam and the previous one.
        if beam.joined
            && let Some(previous) = i.checked_sub(1).map(|j| beams[j])
        {
            // The scan spreads the same light over the whole figure: the
            // more beams, the fainter each sheet.
            let sheet = |c: [f32; 3]| scale(c, strength * 1.5 / (beams.len().max(8) as f32));
            let a = sheet(beam.color);
            let b = sheet(previous.color);
            quad([origin, origin, previous.end, beam.end], [a, b, scale(b, 0.3), scale(a, 0.3)]);
        }
        // The spot where it lands.
        if beam.hit {
            let to_eye = (eye - beam.end).normalize_or_zero();
            let u = to_eye.any_orthonormal_vector() * 0.03;
            let v = to_eye.cross(u);
            let spot = scale(beam.color, strength * 4.0);
            let end = beam.end + to_eye * 0.01;
            quad([end - u - v, end + u - v, end + u + v, end - u + v], [spot; 4]);
        }
    }
    let normals = vec![[0.0f32, 1.0, 0.0]; positions.len()];
    if positions.is_empty() {
        return empty_mesh();
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
        .with_inserted_indices(Indices::U32(indices))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn armed_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<StageContent>()
            .init_resource::<LaserSafety>()
            .add_systems(Update, (safety_inputs, build_frames).chain());
        app
    }

    #[test]
    fn lasers_start_disarmed_and_stop_at_once() {
        let mut app = armed_app();
        let laser = app.world_mut().spawn((Name::new("Laser 1"), LaserProjector::default())).id();
        app.update();
        let runtime = app.world().get::<LaserRuntime>(laser).unwrap();
        assert!(!runtime.target.is_empty(), "the frame is built");
        assert!(!runtime.emitting && runtime.scan.is_empty(), "disarmed at start");
        app.world_mut().resource_mut::<LaserSafety>().arm(true);
        app.update();
        assert!(app.world().get::<LaserRuntime>(laser).unwrap().emitting);
        app.world_mut().resource_mut::<LaserSafety>().emergency_stop("test");
        app.update();
        let runtime = app.world().get::<LaserRuntime>(laser).unwrap();
        assert!(!runtime.emitting && runtime.scan.is_empty());
        let state = app.world().resource::<LaserSafety>().state();
        assert!(state.stopped && !state.armed && state.reason.unwrap().contains("emergency"));
    }

    #[test]
    fn play_changes_disarm() {
        let mut app = armed_app();
        app.init_resource::<EditorState>();
        app.update();
        app.world_mut().resource_mut::<LaserSafety>().arm(true);
        app.update();
        assert!(app.world().resource::<LaserSafety>().armed);
        {
            let mut editor = app.world_mut().resource_mut::<EditorState>();
            editor.playing = true;
            editor.play_revision += 1;
        }
        app.update();
        assert!(!app.world().resource::<LaserSafety>().armed);
    }

    #[test]
    fn a_still_dot_is_never_drawn() {
        let mut app = armed_app();
        app.world_mut().resource_mut::<LaserSafety>().arm(true);
        let laser = app.world_mut().spawn((Name::new("Dot"), LaserProjector { size: 0.001, ..default() })).id();
        app.update();
        let runtime = app.world().get::<LaserRuntime>(laser).unwrap();
        assert!(!runtime.emitting);
        assert!(runtime.warnings.iter().any(|w| w.contains("one spot")));
    }

    #[test]
    fn network_frames_time_out() {
        let mut app = armed_app();
        app.world_mut().resource_mut::<LaserSafety>().arm(true);
        let square = vec![
            LaserPoint { x: -0.5, y: -0.5, color: [0.0, 1.0, 0.0] },
            LaserPoint { x: 0.5, y: -0.5, color: [0.0, 1.0, 0.0] },
            LaserPoint { x: 0.5, y: 0.5, color: [0.0, 1.0, 0.0] },
            LaserPoint { x: -0.5, y: 0.5, color: [0.0, 1.0, 0.0] },
        ];
        let frame: Vec<LaserPoint> = square.iter().cycle().take(200).copied().collect();
        let laser = app
            .world_mut()
            .spawn((Name::new("Net"), LaserProjector { source: LaserSource::Network, size: 1.0, ..default() }, LaserRuntime { network: Some((frame, Instant::now())), ..default() }))
            .id();
        app.update();
        assert!(app.world().get::<LaserRuntime>(laser).unwrap().emitting);
        app.world_mut().get_mut::<LaserRuntime>(laser).unwrap().network.as_mut().unwrap().1 = Instant::now() - std::time::Duration::from_secs(1);
        app.update();
        assert!(!app.world().get::<LaserRuntime>(laser).unwrap().emitting);
    }

    #[test]
    fn field_directions_follow_the_scan_angle() {
        let centre = field_direction(0.0, 0.0, 40.0);
        assert!((centre - Vec3::NEG_Z).length() < 1e-6);
        let edge = field_direction(1.0, 0.0, 40.0);
        assert!((edge.angle_between(Vec3::NEG_Z).to_degrees() - 20.0).abs() < 0.01);
        assert!(field_direction(0.0, 1.0, 40.0).y > 0.0);
        assert!(edge.dot(oxide_render::axes::look_right(Quat::IDENTITY)) > 0.0);
    }
}
