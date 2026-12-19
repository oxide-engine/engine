//! Drawing the bodies: the entities that carry the meshes and the
//! materials, and the shared data around the camera.
//!
//! - An ocean is drawn as patches of one grid around the camera, finer near
//!   it (continuous levels of detail, `oxide_render::water::ocean_patches`).
//! - A lake is a grid clipped to its outline, a river a ribbon along its
//!   path with the flow in each vertex.
//! - [`Shore`]: around the camera, the depth of the bed under the sea level
//!   (from the colliders below) and the scale the zones give the waves
//!   (`Water.wave_scale`). Waves drop in shallow water and in sheltered bays,
//!   on the GPU and in the CPU query alike.
//!
//! The drawing entities are not saved and the Outliner does not show them.

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::NoAutoAabb;
use bevy::asset::RenderAssetUsages;
use bevy::light::NotShadowCaster;
use bevy::mesh::MeshTag;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use oxide_physics::{PhysicsQuery, QueryFilter};
use oxide_remote::EditorOnly;
use oxide_render::water::{self, WaterMaterial, WaterShader, WaterUniform, base_material, mode, ocean_patches, ocean_ranges};
use oxide_render::zones::Zones;
use oxide_spline::Spline;

use crate::body::{BodyWaves, WaterBody, WaterLook, WaterShape, lake_outline, shader_gerstner};
use crate::wakes::Wakes;
use oxide_render::water::WaterScene;
use crate::{WaterClock, WaterSystems};

/// Quads per side of an ocean patch.
pub const PATCH_QUADS: u32 = 32;
/// Side of the smallest ocean patch, metres (half a metre per quad).
pub const LEAF: f32 = 16.0;
/// Levels of detail of the ocean: the last reaches `LOD_BASE · 2^(LODS-1)`.
pub const LODS: usize = 10;
pub const LOD_BASE: f32 = 64.0;

/// Samples per side of the shore grid, and its side in metres (2 m per texel).
pub const SHORE_SAMPLES: usize = 160;
pub const SHORE_SIZE: f32 = 320.0;
/// Maximum bed depth stored in the shore grid, metres. Deeper water is
/// treated as open ocean so bilinear filtering across a submerged drop-off
/// never creates an abrupt wave-scale cliff.
const MAX_SHORE_DEPTH: f32 = 24.0;

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Shore>()
        .add_systems(
            Update,
            (drop_orphans, update_shapes, update_shore, draw_oceans, draw_meshes).chain().in_set(WaterSystems::Draw),
        )
        .add_systems(PostUpdate, sync_water_scene.after(oxide_render::water::scene::follow_main_view));
}

/// Keeps every water material's `scene_view`, `previous_clip`, scene textures,
/// weather rain intensity, and the deferred shoreline wetness band in sync
/// with the current frame's main camera (after `follow_main_view` runs in
/// `PostUpdate`), so moving with WASD or steering a boat never lags
/// `scene_ready()` behind by a frame.
fn sync_water_scene(
    scene: Res<WaterScene>,
    foam_atlas: Option<Res<water::WaterFoamAtlas>>,
    weather: Option<Res<oxide_render::weather::LevelWeather>>,
    mut wetness: Option<ResMut<oxide_render::weather::WaterWetness>>,
    bodies: Query<(&WaterBody, &GlobalTransform, Option<&BodyShape>)>,
    exclusions: Query<(&crate::body::WaterExclusion, &GlobalTransform, &InheritedVisibility)>,
    mut materials: ResMut<Assets<WaterMaterial>>,
) {
    let rain = weather.filter(|w| w.active).map_or(0.0, |w| w.values.rain.clamp(0.0, 1.0));
    let view = scene.view();
    let atlas_handle = foam_atlas.as_ref().map(|a| a.image.clone());
    // Gather the up to MAX_EXCLUSIONS nearest active exclusion boxes.
    let mut boxes: Vec<(f32, Vec4, Vec4)> = exclusions
        .iter()
        .filter(|(ex, _, vis)| vis.get() && ex.size.min_element() > 0.0)
        .map(|(ex, at, _)| {
            let (scale, rot, pos) = at.to_scale_rotation_translation();
            let half = (ex.size * scale.abs()) * 0.5;
            let ahead = oxide_axes::front(rot);
            let yaw = ahead.y.atan2(ahead.x);
            let (sin_y, cos_y) = yaw.sin_cos();
            let dist = pos.distance_squared(scene.eye);
            (dist, Vec4::new(pos.x, pos.y, pos.z, half.x), Vec4::new(cos_y, sin_y, half.y, half.z))
        })
        .collect();
    boxes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut ex_pos = [Vec4::ZERO; water::MAX_EXCLUSIONS];
    let mut ex_rot = [Vec4::ZERO; water::MAX_EXCLUSIONS];
    for (i, (_, p, r)) in boxes.into_iter().take(water::MAX_EXCLUSIONS).enumerate() {
        ex_pos[i] = p;
        ex_rot[i] = r;
    }
    for (_, material) in materials.iter_mut() {
        let ext = &mut material.extension;
        ext.params.scene_view = view;
        ext.params.previous_clip = scene.previous_clip_from_world;
        ext.params.caustics.z = rain;
        ext.params.exclusion_pos = ex_pos;
        ext.params.exclusion_rot = ex_rot;
        ext.scene = scene.image.clone();
        ext.scene_depth = scene.depth.clone();
        ext.reflection = scene.reflection.clone();
        ext.foam_atlas = atlas_handle.clone();
        ext.params.caustics.w = if atlas_handle.is_some() { 1.0 } else { 0.0 };
    }
    if let Some(wetness) = wetness.as_deref_mut() {
        let mut next = oxide_render::weather::WaterWetness::default();
        if let Some((_, at, _)) = bodies.iter().find(|(b, ..)| b.shape == WaterShape::Ocean) {
            next = oxide_render::weather::WaterWetness { slope: Vec2::ZERO, level: at.translation().z, band: 0.45 };
        } else if let Some((_, at, _)) = bodies.iter().find(|(b, ..)| b.shape == WaterShape::Lake) {
            next = oxide_render::weather::WaterWetness { slope: Vec2::ZERO, level: at.translation().z, band: 0.30 };
        } else if let Some((_, _, Some(BodyShape::River(river)))) = bodies.iter().find(|(b, ..)| b.shape == WaterShape::River)
            && river.samples.len() >= 2
        {
            let first = river.samples.first().unwrap();
            let last = river.samples.last().unwrap();
            let delta = last.at - first.at;
            let len_sq = delta.length_squared();
            let slope = if len_sq > 1.0 { delta * ((last.level - first.level) / len_sq) } else { Vec2::ZERO };
            let level = first.level - first.at.dot(slope);
            next = oxide_render::weather::WaterWetness { slope, level, band: 0.32 };
        }
        if *wetness != next {
            *wetness = next;
        }
    }
}

/// What draws a body or a domain is not its child (the ocean patches stay in
/// world space): when the body goes (deleted, or its level closed), its
/// drawing goes too, or the sea of the last level stays on screen.
#[allow(clippy::type_complexity)]
fn drop_orphans(
    mut commands: Commands,
    drawings: Query<(Entity, &oxide_remote::FramedWith), Or<(With<OceanPatch>, With<BodyMesh>, With<crate::flow::DomainMesh>)>>,
    owners: Query<(), Or<(With<WaterBody>, With<crate::FlowDomain>)>>,
) {
    for (entity, owner) in &drawings {
        if !owners.contains(owner.0) {
            commands.entity(entity).try_despawn();
        }
    }
}

/// The shape of a lake or a river on the ground, kept up to date from its
/// spline (for the query and the meshes).
#[derive(Component, Clone, Debug, PartialEq)]
pub enum BodyShape {
    /// The outline, world ground positions.
    Lake(Vec<Vec2>),
    River(RiverPath),
}

/// A river as a line of samples.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RiverPath {
    pub samples: Vec<RiverSample>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RiverSample {
    pub at: Vec2,
    /// Height of the water.
    pub level: f32,
    pub half_width: f32,
    /// Downstream, unit.
    pub direction: Vec2,
}

impl RiverPath {
    pub fn from_spline(spline: &Spline, transform: &GlobalTransform) -> Self {
        let n = spline.points.len();
        if n < 2 {
            return Self::default();
        }
        let segments = spline.segments().max(1);
        let steps = (segments * 12).max(2);
        let scale = transform.compute_transform().scale.x.abs().max(1e-3);
        let mut samples = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32 * segments as f32;
            let at = transform.transform_point(spline.position(t));
            let ahead = transform.affine().transform_vector3(spline.velocity(t)).truncate().normalize_or(Vec2::X);
            let (width, _) = spline.width_and_roll(t);
            samples.push(RiverSample { at: at.truncate(), level: at.z, half_width: (width * scale * 0.5).max(0.1), direction: ahead });
        }
        Self { samples }
    }

    /// The river at a ground point: its level, the direction it flows and
    /// how far across it the point is (0 in the middle, 1 at a bank).
    pub fn at(&self, point: Vec2) -> Option<(f32, Vec2, f32)> {
        let mut best: Option<(f32, (f32, Vec2, f32))> = None;
        for pair in self.samples.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let segment = b.at - a.at;
            let length = segment.length_squared();
            let t = if length > 0.0 { ((point - a.at).dot(segment) / length).clamp(0.0, 1.0) } else { 0.0 };
            let nearest = a.at + segment * t;
            let distance = point.distance(nearest);
            let half_width = a.half_width + (b.half_width - a.half_width) * t;
            if distance > half_width {
                continue;
            }
            if best.as_ref().is_none_or(|(d, _)| distance < *d) {
                let level = a.level + (b.level - a.level) * t;
                let direction = a.direction.lerp(b.direction, t).normalize_or(Vec2::X);
                best = Some((distance, (level, direction, distance / half_width)));
            }
        }
        best.map(|(_, hit)| hit)
    }
}

/// Keeps [`BodyShape`] in step with the splines.
fn update_shapes(
    mut commands: Commands,
    bodies: Query<(Entity, &WaterBody, Option<&Spline>, &GlobalTransform, Option<&BodyShape>), Or<(Changed<WaterBody>, Changed<Spline>, Changed<GlobalTransform>, Without<BodyShape>)>>,
) {
    for (entity, body, spline, transform, current) in &bodies {
        let shape = match (body.shape, spline) {
            (WaterShape::Lake, Some(spline)) => Some(BodyShape::Lake(lake_outline(spline, transform))),
            (WaterShape::River, Some(spline)) => Some(BodyShape::River(RiverPath::from_spline(spline, transform))),
            _ => None,
        };
        match shape {
            Some(shape) if current != Some(&shape) => {
                commands.entity(entity).try_insert(shape);
            }
            None if current.is_some() => {
                commands.entity(entity).try_remove::<BodyShape>();
            }
            _ => {}
        }
    }
}

/// Around the camera: the scale of the waves (zones) and the depth of the
/// bed under the sea.
#[derive(Resource, Clone, Debug, Default)]
pub struct Shore {
    /// World ground position of the grid's corner.
    pub origin: Vec2,
    /// The level the depths are measured from.
    pub level: f32,
    pub scale: Vec<f32>,
    pub depth: Vec<f32>,
    pub image: Option<Handle<Image>>,
    /// Something changed: fill again even if the camera did not move.
    pub dirty: bool,
}

impl Shore {
    fn cell() -> f32 {
        SHORE_SIZE / SHORE_SAMPLES as f32
    }

    /// The scale of the waves and the depth of the bed at a point, when the
    /// grid covers it.
    pub fn at(&self, point: Vec2) -> (f32, Option<f32>) {
        if self.scale.len() != SHORE_SAMPLES * SHORE_SAMPLES {
            return (1.0, None);
        }
        let p = (point - self.origin) / Self::cell() - Vec2::splat(0.5);
        let max = (SHORE_SAMPLES - 1) as f32;
        if p.x < 0.0 || p.y < 0.0 || p.x > max || p.y > max {
            return (1.0, None);
        }
        let (x0, y0) = (p.x.floor() as usize, p.y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(SHORE_SAMPLES - 1), (y0 + 1).min(SHORE_SAMPLES - 1));
        let (fx, fy) = (p.x - x0 as f32, p.y - y0 as f32);
        let lerp = |v: &[f32]| {
            let at = |x: usize, y: usize| v[y * SHORE_SAMPLES + x];
            let top = at(x0, y0) + (at(x1, y0) - at(x0, y0)) * fx;
            let bottom = at(x0, y1) + (at(x1, y1) - at(x0, y1)) * fx;
            top + (bottom - top) * fy
        };
        (lerp(&self.scale), Some(lerp(&self.depth)))
    }

    /// The uniform values of the grid.
    pub fn area(&self) -> Vec4 {
        if self.image.is_some() { Vec4::new(self.origin.x, self.origin.y, SHORE_SIZE, 1.0) } else { Vec4::ZERO }
    }
}

/// What zones can change on the water at a point (`Water.wave_scale`).
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default)]
pub struct WaterZoneTarget {
    /// Multiplies the height of the waves: 0 a sheltered bay, 2 a storm.
    pub wave_scale: f32,
}

impl Default for WaterZoneTarget {
    fn default() -> Self {
        Self { wave_scale: 1.0 }
    }
}

/// How the zones call the water.
pub const ZONE_TARGET: &str = "Water";

/// The camera the water is drawn around.
pub(crate) fn main_camera<'a>(cameras: impl Iterator<Item = (&'a Camera, &'a GlobalTransform)>) -> Option<Vec3> {
    let mut best: Option<(isize, Vec3)> = None;
    for (camera, transform) in cameras {
        if camera.is_active && best.is_none_or(|(order, _)| camera.order > order) {
            best = Some((camera.order, transform.translation()));
        }
    }
    best.map(|(_, at)| at)
}

/// Something that changes what lies under the water: a body or a collider
/// came, went or changed (a level opened, a rock moved in the editor).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct WorldChanged<'w, 's> {
    bodies: Query<'w, 's, (), Added<WaterBody>>,
    gone_bodies: RemovedComponents<'w, 's, WaterBody>,
    colliders: Query<'w, 's, (), (With<oxide_physics::Collider>, Or<(Added<oxide_physics::Collider>, Changed<oxide_physics::Collider>)>)>,
    gone_colliders: RemovedComponents<'w, 's, oxide_physics::Collider>,
}

impl WorldChanged<'_, '_> {
    pub(crate) fn any(mut self) -> bool {
        !self.bodies.is_empty() || !self.colliders.is_empty() || self.gone_bodies.read().count() > 0 || self.gone_colliders.read().count() > 0
    }
}

#[allow(clippy::too_many_arguments)]
fn update_shore(
    mut shore: ResMut<Shore>,
    cameras: Query<(&Camera, &GlobalTransform), crate::Viewers>,
    oceans: Query<(&WaterBody, &GlobalTransform)>,
    changed: Query<(), Or<(Changed<oxide_render::zones::Zone>, Changed<oxide_render::zones::ZoneSphere>, Changed<oxide_render::zones::ZoneRegion>)>>,
    world_changed: WorldChanged,
    mut stale: Local<bool>,
    zones: Zones,
    physics: PhysicsQuery,
    mut images: ResMut<Assets<Image>>,
) {
    // Colliders reach the physics at the end of the frame they appear in:
    // the bed is measured again on the next one.
    let measure_again = std::mem::replace(&mut *stale, world_changed.any());
    let Some(camera) = main_camera(cameras.iter()) else { return };
    let level = oceans.iter().find(|(body, _)| body.shape == WaterShape::Ocean).map(|(_, at)| at.translation().z);
    let has_water = !oceans.is_empty();
    if !has_water {
        return;
    }
    let level = level.unwrap_or(camera.z);
    let cell = Shore::cell();
    let center = shore.origin + Vec2::splat(SHORE_SIZE * 0.5);
    let moved = shore.scale.is_empty() || camera.truncate().distance(center) > SHORE_SIZE * 0.2 || (shore.level - level).abs() > 0.01;
    if !moved && !shore.dirty && changed.is_empty() && !measure_again {
        return;
    }
    // Snapped to the cells, so samples do not swim as the camera moves.
    let origin = ((camera.truncate() - Vec2::splat(SHORE_SIZE * 0.5)) / cell).floor() * cell;
    let n = SHORE_SAMPLES;
    let mut scale = vec![1.0f32; n * n];
    let mut depth = vec![MAX_SHORE_DEPTH; n * n];
    // The bed and the shore, not what floats on the water.
    let filter = QueryFilter::default().without_sensors().without_dynamic();
    let top = level + 300.0;
    for y in 0..n {
        for x in 0..n {
            let at = origin + (Vec2::new(x as f32, y as f32) + 0.5) * cell;
            let i = y * n + x;
            if !zones.is_empty() {
                let mut target = WaterZoneTarget::default();
                zones.resolve(ZONE_TARGET, &mut target, at.extend(level));
                scale[i] = target.wave_scale.max(0.0);
            }
            if let Some(hit) = physics.raycast(at.extend(top), Dir3::NEG_Z, 600.0, &filter) {
                depth[i] = (level - hit.point.z).clamp(-10.0, MAX_SHORE_DEPTH);
            }
        }
    }
    // Smooth the bed depth slightly (two separable [1, 2, 1] passes, ~4 m
    // radius) so vertical underwater drop-offs ramp wave amplitude smoothly
    // instead of creating a razor-sharp seam; a linear beach slope is
    // unchanged by a symmetric blur.
    blur_grid(&mut depth, n);
    blur_grid(&mut depth, n);
    // The texture: r scale, g depth (half floats).
    let mut bytes = Vec::with_capacity(n * n * 8);
    for i in 0..n * n {
        for v in [scale[i], depth[i], 0.0, 0.0] {
            bytes.extend_from_slice(&half_bits(v).to_le_bytes());
        }
    }
    let extent = Extent3d { width: n as u32, height: n as u32, depth_or_array_layers: 1 };
    let existing = shore.image.clone().filter(|h| images.contains(h));
    match existing {
        Some(handle) => {
            if let Some(mut image) = images.get_mut(&handle) {
                image.data = Some(bytes);
            }
        }
        None => {
            let mut image = Image::new(extent, TextureDimension::D2, bytes, TextureFormat::Rgba16Float, RenderAssetUsages::default());
            image.sampler = bevy::image::ImageSampler::linear();
            shore.image = Some(images.add(image));
        }
    }
    shore.origin = origin;
    shore.level = level;
    shore.scale = scale;
    shore.depth = depth;
    shore.dirty = false;
}

/// One separable `[1, 2, 1] / 4` smoothing pass over an `n × n` grid.
fn blur_grid(values: &mut [f32], n: usize) {
    if n < 3 {
        return;
    }
    let mut tmp = vec![0.0f32; n * n];
    for y in 0..n {
        let row = y * n;
        for x in 0..n {
            let l = values[row + x.saturating_sub(1)];
            let c = values[row + x];
            let r = values[row + (x + 1).min(n - 1)];
            tmp[row + x] = 0.25 * l + 0.5 * c + 0.25 * r;
        }
    }
    for y in 0..n {
        let ym = y.saturating_sub(1) * n;
        let yc = y * n;
        let yp = (y + 1).min(n - 1) * n;
        for x in 0..n {
            values[yc + x] = 0.25 * tmp[ym + x] + 0.5 * tmp[yc + x] + 0.25 * tmp[yp + x];
        }
    }
}

/// IEEE half from f32 (round to nearest, no NaN handling needed here).
pub(crate) fn half_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x7f_ffff;
    if exponent <= 0 {
        return sign;
    }
    if exponent >= 31 {
        return sign | 0x7bff;
    }
    let half = sign | ((exponent as u16) << 10) | ((mantissa >> 13) as u16);
    // Round half up.
    if mantissa & 0x1000 != 0 { half + 1 } else { half }
}

/// The drawing of a body: its material and entities.
#[derive(Component, Default)]
pub struct BodyDrawing {
    pub material: Handle<WaterMaterial>,
    pub mesh: Option<Handle<Mesh>>,
    /// Ocean patches, or the one entity of a lake or river.
    pub entities: Vec<Entity>,
    /// The shape the mesh was built from.
    built: Option<BodyShape>,
}

/// The shared grids of the ocean patches: the whole node, and the quarter of
/// a node drawn at its parent's level (half the quads over half the side, so
/// its vertices line up with the neighbours of that level).
#[derive(Resource)]
struct PatchMesh {
    whole: Handle<Mesh>,
    quarter: Handle<Mesh>,
}

/// The `MeshTag` of a patch: its level, and in bit 16 whether it is a quarter.
pub fn patch_tag(patch: &OceanPatchDraw) -> u32 {
    patch.level | ((patch.quarter as u32) << 16)
}

/// A patch as it is drawn.
pub struct OceanPatchDraw {
    pub level: u32,
    pub quarter: bool,
}

/// The values of a body's material.
pub fn body_uniform(body: &WaterBody, waves: &BodyWaves, clock: &WaterClock, shore: &Shore, surface_mode: u32, level: f32) -> WaterUniform {
    let mut u = WaterUniform::default();
    let cascades = waves.cascades.len().min(4) as u32;
    u.counts = UVec4::new(surface_mode, if waves.images.is_some() { cascades } else { 0 }, 0, PATCH_QUADS);
    u.surface = Vec4::new(level, clock.seconds(), body.waves.foam.max(0.0), body.look.roughness.clamp(0.0, 1.0));
    for (i, cascade) in waves.cascades.iter().take(4).enumerate() {
        u.lengths[i] = cascade.length;
        // Each cascade fades where its waves get smaller than a few pixels.
        u.fades[i] = water::cascade_fade(cascade.length, cascade.size as u32);
    }
    look_uniform(&mut u, &body.look);
    waves_uniform(&mut u, waves);
    u.set_gerstner(&shader_gerstner(&body.waves.gerstner));
    u.shore_area = shore.area();
    u.set_lods(&ocean_ranges(LOD_BASE, LODS));
    u
}

/// The wind and the height of a body's waves, for the foam streaks and the
/// light through the crests.
pub fn waves_uniform(u: &mut WaterUniform, waves: &BodyWaves) {
    let wind = waves.built.as_ref().map_or(0.0, |settings| settings.wind_direction.to_radians());
    u.absorption.w = wind;
    u.flow.w = waves.height.max(0.0);
}

pub fn look_uniform(u: &mut WaterUniform, look: &WaterLook) {
    let a = look.absorption();
    u.absorption = a.extend(0.0);
    u.scattering = look.scattering().extend(look.glow.max(0.0));
    u.caustics = Vec4::new(look.caustics.max(0.0), 0.0, 0.0, 0.0);
    let foam = look.foam_color.to_linear();
    u.foam = Vec4::new(foam.red, foam.green, foam.blue, look.shore_foam.max(0.0));
}

#[allow(clippy::too_many_arguments)]
fn draw_oceans(
    mut commands: Commands,
    mut bodies: Query<(Entity, &WaterBody, &BodyWaves, &GlobalTransform, &InheritedVisibility, Option<&mut BodyDrawing>)>,
    mut patches: Query<(&mut Transform, &mut MeshTag, &mut Aabb, &mut Mesh3d), With<OceanPatch>>,
    cameras: Query<(&Camera, &GlobalTransform), crate::Viewers>,
    clock: Res<WaterClock>,
    shore: Res<Shore>,
    wakes: Res<Wakes>,
    scene: Res<WaterScene>,
    patch_mesh: Option<Res<PatchMesh>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<WaterMaterial>>,
) {
    let camera = main_camera(cameras.iter());
    let (whole, quarter) = match patch_mesh {
        Some(mesh) => (mesh.whole.clone(), mesh.quarter.clone()),
        None => {
            let whole = meshes.add(water::grid_mesh(PATCH_QUADS));
            let quarter = meshes.add(water::grid_mesh(PATCH_QUADS / 2));
            commands.insert_resource(PatchMesh { whole: whole.clone(), quarter: quarter.clone() });
            (whole, quarter)
        }
    };
    let ranges = ocean_ranges(LOD_BASE, LODS);
    for (entity, body, waves, transform, visible, drawing) in &mut bodies {
        if body.shape != WaterShape::Ocean {
            continue;
        }
        let level = transform.translation().z;
        let params = body_uniform(body, waves, &clock, &shore, mode::OCEAN, level);
        let Some(mut drawing) = drawing else {
            let material = materials.add(WaterMaterial { base: base_material(), extension: shader(params, waves, &shore, &wakes, &scene) });
            commands.entity(entity).try_insert(BodyDrawing { material, ..default() });
            continue;
        };
        if let Some(mut material) = materials.get_mut(&drawing.material) {
            material.extension = shader(params, waves, &shore, &wakes, &scene);
        }
        let wanted = match (camera, visible.get()) {
            (Some(camera), true) => ocean_patches(camera - Vec3::Z * level, LEAF, &ranges, 0.0),
            _ => Vec::new(),
        };
        // Reuse the entities, add or remove the difference.
        while drawing.entities.len() > wanted.len() {
            if let Some(extra) = drawing.entities.pop() {
                commands.entity(extra).try_despawn();
            }
        }
        let height = waves.field.max_height().max(1.0) + 2.0;
        for (i, patch) in wanted.iter().enumerate() {
            let place = Transform::from_translation(patch.corner.extend(level)).with_scale(Vec3::new(patch.size, patch.size, 1.0));
            let bounds = Aabb::from_min_max(Vec3::new(-0.05, -0.05, -height), Vec3::new(1.05, 1.05, height));
            let draw = OceanPatchDraw { level: patch.level, quarter: patch.size < LEAF * 2f32.powi(patch.level as i32) * 0.75 };
            let tag = MeshTag::new(patch_tag(&draw));
            let mesh = if draw.quarter { quarter.clone() } else { whole.clone() };
            if let Some(existing) = drawing.entities.get(i).copied() {
                if let Ok((mut at, mut current, mut aabb, mut current_mesh)) = patches.get_mut(existing) {
                    at.set_if_neq(place);
                    current.set_if_neq(tag);
                    aabb.set_if_neq(bounds);
                    if current_mesh.0 != mesh {
                        current_mesh.0 = mesh;
                    }
                    continue;
                }
            }
            let spawned = commands
                .spawn((
                    OceanPatch,
                    Name::new("Ocean Patch"),
                    (EditorOnly, oxide_remote::FramedWith(entity)),
                    Mesh3d(mesh),
                    MeshMaterial3d(drawing.material.clone()),
                    tag,
                    place,
                    bounds,
                    NoAutoAabb,
                    NotShadowCaster,
                ))
                .id();
            if i < drawing.entities.len() {
                drawing.entities[i] = spawned;
            } else {
                drawing.entities.push(spawned);
            }
        }
    }
}

fn shader(mut params: WaterUniform, waves: &BodyWaves, shore: &Shore, wakes: &Wakes, scene: &WaterScene) -> WaterShader {
    params.wakes_area = wakes.area();
    params.scene_view = scene.view();
    params.previous_clip = scene.previous_clip_from_world;
    scene.limit(&mut params);
    let (displacement, normals) = match &waves.images {
        Some((_, displacement, normals)) => (Some(displacement.clone()), Some(normals.clone())),
        None => (None, None),
    };
    WaterShader { params, displacement, normals, flow: None, flow_foam: None, shore: shore.image.clone(), wakes: wakes.image.clone(), scene: scene.image.clone(), scene_depth: scene.depth.clone(), reflection: scene.reflection.clone(), foam_atlas: None }
}

/// An ocean patch entity.
#[derive(Component)]
pub struct OceanPatch;

/// The mesh entity of a lake or a river.
#[derive(Component)]
pub struct BodyMesh;

#[allow(clippy::too_many_arguments)]
fn draw_meshes(
    mut commands: Commands,
    mut bodies: Query<(Entity, &WaterBody, &BodyWaves, &GlobalTransform, &InheritedVisibility, Option<&BodyShape>, Option<&mut BodyDrawing>)>,
    mut shown: Query<&mut Visibility, With<BodyMesh>>,
    clock: Res<WaterClock>,
    shore: Res<Shore>,
    wakes: Res<Wakes>,
    scene: Res<WaterScene>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<WaterMaterial>>,
) {
    for (entity, body, waves, transform, visible, shape, drawing) in &mut bodies {
        if body.shape == WaterShape::Ocean {
            continue;
        }
        let level = transform.translation().z;
        let params = body_uniform(body, waves, &clock, &shore, mode::MESH, level);
        let Some(mut drawing) = drawing else {
            let material = materials.add(WaterMaterial { base: base_material(), extension: shader(params, waves, &shore, &wakes, &scene) });
            commands.entity(entity).try_insert(BodyDrawing { material, ..default() });
            continue;
        };
        if let Some(mut material) = materials.get_mut(&drawing.material) {
            material.extension = shader(params, waves, &shore, &wakes, &scene);
        }
        // A changed shape: a new mesh.
        if drawing.built.as_ref() != shape {
            drawing.built = shape.cloned();
            let mesh = shape.and_then(|shape| match shape {
                BodyShape::Lake(outline) => lake_mesh(outline, level),
                BodyShape::River(river) => river_mesh(river, body.flow_speed),
            });
            for old in drawing.entities.drain(..) {
                commands.entity(old).try_despawn();
            }
            if let Some(mesh) = mesh {
                let handle = meshes.add(mesh);
                drawing.mesh = Some(handle.clone());
                let spawned = commands
                    .spawn((
                        BodyMesh,
                        Name::new("Water Surface"),
                        (EditorOnly, oxide_remote::FramedWith(entity)),
                        Mesh3d(handle),
                        MeshMaterial3d(drawing.material.clone()),
                        Transform::IDENTITY,
                        NotShadowCaster,
                    ))
                    .id();
                drawing.entities.push(spawned);
            }
        }
        for e in &drawing.entities {
            if let Ok(mut visibility) = shown.get_mut(*e) {
                visibility.set_if_neq(if visible.get() { Visibility::Inherited } else { Visibility::Hidden });
            }
        }
    }
}

/// A grid clipped to the outline, a cell beyond it so the edge hides under
/// the shore.
pub fn lake_mesh(outline: &[Vec2], level: f32) -> Option<Mesh> {
    if outline.len() < 3 {
        return None;
    }
    let (min, max) = outline.iter().fold((Vec2::MAX, Vec2::MIN), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
    let extent = max - min;
    let cell = (extent.max_element() / 160.0).max(0.5);
    let (nx, ny) = (((extent.x / cell).ceil() as usize + 2).max(2), ((extent.y / cell).ceil() as usize + 2).max(2));
    let origin = min - Vec2::splat(cell);
    let mut index: HashMap<(usize, usize), u32> = HashMap::default();
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut vertex = |x: usize, y: usize, positions: &mut Vec<[f32; 3]>| -> u32 {
        *index.entry((x, y)).or_insert_with(|| {
            let p = origin + Vec2::new(x as f32, y as f32) * cell;
            positions.push([p.x, p.y, level]);
            positions.len() as u32 - 1
        })
    };
    for y in 0..ny {
        for x in 0..nx {
            let center = origin + (Vec2::new(x as f32, y as f32) + 0.5) * cell;
            // Inside, or within a cell of the edge.
            if !oxide_spline::inside(outline, center) && oxide_spline::distance_to_outline(outline, center) > cell * 1.5 {
                continue;
            }
            let a = vertex(x, y, &mut positions);
            let b = vertex(x + 1, y, &mut positions);
            let c = vertex(x + 1, y + 1, &mut positions);
            let d = vertex(x, y + 1, &mut positions);
            indices.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
    if indices.is_empty() {
        return None;
    }
    let flow = vec![[0.0f32, 0.0]; positions.len()];
    Some(water::surface_mesh(positions, flow, indices))
}

/// A ribbon along the river, a little wider than it, with the flow of each
/// vertex.
pub fn river_mesh(river: &RiverPath, speed: f32) -> Option<Mesh> {
    let samples = &river.samples;
    if samples.len() < 2 {
        return None;
    }
    const ACROSS: usize = 8;
    let mut positions = Vec::with_capacity(samples.len() * (ACROSS + 1));
    let mut flow = Vec::with_capacity(positions.capacity());
    for s in samples {
        let side = Vec2::new(-s.direction.y, s.direction.x);
        for j in 0..=ACROSS {
            let across = j as f32 / ACROSS as f32 * 2.0 - 1.0;
            let p = s.at + side * across * s.half_width * 1.15;
            positions.push([p.x, p.y, s.level]);
            let profile = 1.5 * (1.0 - across * across).max(0.0);
            let v = s.direction * speed * profile;
            flow.push([v.x, v.y]);
        }
    }
    let mut indices = Vec::new();
    let row = (ACROSS + 1) as u32;
    for i in 0..samples.len() as u32 - 1 {
        for j in 0..ACROSS as u32 {
            let a = i * row + j;
            let b = a + 1;
            let c = a + row + 1;
            let d = a + row;
            indices.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
    Some(water::surface_mesh(positions, flow, indices))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_drawing_of_a_body_goes_with_it() {
        let mut world = World::new();
        let body = world.spawn(WaterBody::ocean()).id();
        let patch = world.spawn((OceanPatch, oxide_remote::FramedWith(body))).id();
        let mut system = IntoSystem::into_system(drop_orphans);
        system.initialize(&mut world);
        system.run((), &mut world).unwrap();
        world.flush();
        assert!(world.get_entity(patch).is_ok(), "kept while the body is there");
        world.despawn(body);
        system.run((), &mut world).unwrap();
        world.flush();
        assert!(world.get_entity(patch).is_err(), "gone with the body");
    }

    use super::*;

    #[test]
    fn a_river_knows_its_level_and_direction() {
        let spline = Spline::path([Vec3::new(0.0, 0.0, 10.0), Vec3::new(100.0, 0.0, 5.0)]);
        let mut spline = spline;
        for p in &mut spline.points {
            p.width = 8.0;
        }
        let river = RiverPath::from_spline(&spline, &GlobalTransform::IDENTITY);
        let (level, direction, across) = river.at(Vec2::new(50.0, 2.0)).expect("in the river");
        assert!((level - 7.5).abs() < 0.3, "{level}");
        assert!(direction.x > 0.99);
        assert!((across - 0.5).abs() < 0.05, "{across}");
        assert!(river.at(Vec2::new(50.0, 6.0)).is_none());
        assert!(river_mesh(&river, 1.0).is_some());
    }

    #[test]
    fn a_lake_mesh_covers_its_outline() {
        let outline = vec![Vec2::new(0.0, 0.0), Vec2::new(20.0, 0.0), Vec2::new(20.0, 10.0), Vec2::new(0.0, 10.0)];
        let mesh = lake_mesh(&outline, 3.0).unwrap();
        assert!(mesh.count_vertices() > 100);
        assert!(lake_mesh(&outline[..2], 0.0).is_none());
    }

    #[test]
    fn half_floats_round_trip_simple_values() {
        assert_eq!(half_bits(1.0), 0x3c00);
        assert_eq!(half_bits(0.0), 0);
        assert_eq!(half_bits(-2.0), 0xc000);
        assert_eq!(half_bits(1000.0), 0x63d0);
    }

    #[test]
    fn the_shore_reads_back_what_it_holds() {
        let n = SHORE_SAMPLES;
        let shore = Shore { origin: Vec2::ZERO, scale: vec![0.5; n * n], depth: vec![12.0; n * n], image: None, ..default() };
        assert_eq!(shore.at(Vec2::splat(100.0)), (0.5, Some(12.0)));
        assert_eq!(shore.at(Vec2::splat(-100.0)), (1.0, None));
    }

    #[test]
    fn systems_have_compatible_access() {
        IntoSystem::into_system(update_shapes).initialize(&mut World::new());
        IntoSystem::into_system(update_shore).initialize(&mut World::new());
        IntoSystem::into_system(draw_oceans).initialize(&mut World::new());
        IntoSystem::into_system(draw_meshes).initialize(&mut World::new());
        IntoSystem::into_system(sync_water_scene).initialize(&mut World::new());
    }
}
