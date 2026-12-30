//! Bulk instances: thousands of still copies of the same mesh (the
//! vegetation) in a single entity.
//!
//! Instances that move are copied to the GPU at every frame; these sit in a
//! part of the buffer that stays, and are written only when a block changes.
//! With them are the ordinary instances that stand still (`settled.rs`).
//! Instance 0 is not drawn: it brings the time to the shaders, for the wind.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use bevy::math::{Affine3A, Mat4};
use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};

use super::asset::FacetAsset;
use super::material::{ExtractedMaterials, InstanceMaterial, Motion};
use super::render::{FacetGpuMeshes, GpuInstance, NO_MESH};
use super::settled::{PAGE, Settled};
use crate::material_graph::GraphMaterialAsset;

/// Copies of a mesh, in world space: the transform of the entity does not matter.
#[derive(Component, Clone)]
#[require(Transform, Visibility)]
pub struct FacetInstances {
    pub asset: Handle<FacetAsset>,
    pub mesh: u32,
    pub material: Handle<StandardMaterial>,
    /// Optional Opaque/Masked graph material overriding `material` (including
    /// Simple Wind / World Position Offset).
    pub graph_material: Option<Handle<GraphMaterialAsset>>,
    pub instances: Arc<Vec<BulkInstance>>,
    pub cast_shadows: bool,
    /// How much the wind bends them (0 = still, up to 7.97).
    pub wind: f32,
    /// Per-instance brightness and subtle hue variation (0 = uniform, up to 0.5).
    pub color_variation: f32,
    /// Two-sided light transmission through thin foliage (0 = off, up to 1.0).
    pub subsurface: f32,
    pub on_ground: OnGround,
}

/// On an entity with [`FacetInstances`]: its copies are what the objects of a large world look
/// like from afar. The indirect light and the shadows of the lamps, which are about what is
/// near, do not know of them.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct FarCopies {
    /// Stretches of the list that are not drawn: the objects themselves are there.
    pub hidden: Vec<Range<u32>>,
}

/// How the copies meet the ground of the terrain they stand on (`crate::ground`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OnGround {
    /// They rise and sink with the relief of the ground under their [`Foot`]: how many
    /// metres at most. 0: they stay where they are.
    pub relief: f32,
    /// Metres above the ground within which they take its look, up to 1.5 (0 = not at all).
    pub blend: f32,
}

impl FacetInstances {
    pub(crate) fn instance_material(&self) -> InstanceMaterial {
        match &self.graph_material {
            Some(graph) => InstanceMaterial::Graph(graph.id()),
            None => InstanceMaterial::Standard(self.material.id()),
        }
    }
}

/// Weather wind extracted for Facet's bulk foliage shaders:
/// `[wind_now_x, wind_now_y, gust_factor, active (0 or 1)]`.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub(crate) struct ExtractedFacetWind(pub [f32; 4]);

pub(crate) fn extract_wind(
    weather: Extract<Option<Res<crate::weather::ViewWeather>>>,
    mut out: ResMut<ExtractedFacetWind>,
) {
    out.0 = match weather.as_deref() {
        Some(w) if w.active => [w.wind_now[0], w.wind_now[1], w.gust, 1.0],
        _ => [0.0; 4],
    };
}

#[derive(Clone, Copy, Debug)]
pub struct BulkInstance {
    pub world_from_local: Affine3A,
    /// Distance from the camera beyond which it is not drawn (0 = always).
    pub draw_distance: f32,
    pub foot: Foot,
    /// How far it has come since it was last drawn, in metres: zero for what is where it was,
    /// and for what is new. The frames before are found by this (motion vectors): without it
    /// copies that are moved leave a trail.
    pub shift: Vec3,
}

/// Where a copy that follows the relief of the ground stands ([`OnGround::relief`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Foot {
    /// From the origin of the copy, in metres along the ground: the pieces of a plant
    /// have origins of their own, and rise together.
    pub offset: Vec2,
    /// How much more than on flat ground the relief raises it, as a fraction: on a slope
    /// the relief is measured along the slant.
    pub steep: f32,
    /// How high the whole plant is, in metres: the wind bends all its pieces as one.
    /// 0: each vertex as if the plant ended there.
    pub tall: f32,
}

/// Bits 16–25 of the instances' `flags`: by how much the material and the relief of the
/// ground (`relief`, in metres) can move the vertices, rounded up (`moved` in `cull.wesl`), and
/// whether the material goes on moving them by itself. In tenths of a metre up to 25.6 m, and
/// four tenths at a time from there on: a material may ask for a hundred metres.
pub(crate) fn motion_flags(motion: Motion, relief: f32) -> u32 {
    let metres = motion.margin + relief;
    let tenths = (metres * 10.0).ceil().max(0.0);
    let steps = if tenths <= 256.0 { tenths } else { (256.0 + ((metres - 25.6) * 2.5).ceil()).min(511.0) };
    ((steps as u32) << 16) | if motion.by_itself { MOVES_ITSELF } else { 0 }
}

/// Its shadow in the pages of a virtual shadow map near the camera is drawn at every frame.
const MOVES_ITSELF: u32 = 1 << 25;

/// Bits 26–30: how many tenths of a metre above the ground the blend with it goes, and
/// whether the instance follows its relief (`facet.wesl`).
fn ground_flags(on_ground: OnGround) -> u32 {
    let blend = ((on_ground.blend.clamp(0.0, 1.5) * 10.0).round() as u32).min(0x0f) << 26;
    blend | if on_ground.relief > 0.0 { ON_RELIEF } else { 0 }
}

const ON_RELIEF: u32 = 1 << 30;
/// In the instances' `flags`: no shadow.
const NO_SHADOW: u32 = 1 << 31;

struct Batch {
    source: FacetInstances,
    /// Of [`FarCopies`].
    hidden: Vec<Range<u32>>,
    visible: bool,
    range: Range<u32>,
    /// World-space AABB enclosing all instances of this batch plus wind/WPO margin.
    bounds: Option<(Vec3, Vec3)>,
    /// Maximum draw distance across instances (`0.0` = at least one has no limit).
    max_draw_distance: f32,
    /// Of the material, to detect live edits.
    motion: Motion,
    /// Its instances have just come: [`BulkInstance::shift`] counts for one frame.
    fresh: bool,
}

#[derive(Resource)]
pub(crate) struct BulkInstances {
    batches: HashMap<Entity, Batch>,
    /// The ordinary instances that stand still.
    pub(crate) settled: Settled,
    /// Blocks to rewrite on the GPU.
    changed: Vec<Entity>,
    /// Those that moved in the last frame, and stand still from the next.
    shifted: Vec<Entity>,
    free: RangeAllocator,
    /// Copy in RAM of the part that stays, for when the buffer grows.
    mirror: Vec<GpuInstance>,
    dirty: Vec<Range<u32>>,
    /// The materials of what stays: always first, so their index does not change. The place of
    /// one that nobody uses any more is for the next that comes.
    materials: Vec<InstanceMaterial>,
    /// Instances that this GPU can bind at once.
    limit: u32,
    prev_wind: [f32; 4],
    /// How far the swaying has gone: see [`advance_phase`].
    wind_phase: f64,
    revision: u64,
    buffer: Option<Buffer>,
    /// The meshes have other numbers (some have just come, or gone): for the shadow maps
    /// that stay.
    renumbered: bool,
}

impl Default for BulkInstances {
    fn default() -> Self {
        Self {
            batches: default(),
            settled: default(),
            changed: default(),
            shifted: default(),
            free: RangeAllocator::default(),
            mirror: vec![EMPTY],
            dirty: default(),
            materials: default(),
            limit: u32::MAX,
            prev_wind: [0.0; 4],
            wind_phase: 0.0,
            revision: 0,
            renumbered: false,
            buffer: None,
        }
    }
}

pub(crate) const EMPTY: GpuInstance = GpuInstance { world_from_local: [[0.0; 4]; 4], local_from_world: [[0.0; 4]; 4], mesh: NO_MESH, _pad: [0; 3] };

type ChangedBatch = Or<(Changed<FacetInstances>, Changed<InheritedVisibility>, Changed<FarCopies>)>;

pub(crate) fn extract_bulk(
    changed: Extract<Query<(Entity, &FacetInstances, &InheritedVisibility, Option<&FarCopies>), ChangedBatch>>,
    mut removed: Extract<RemovedComponents<FacetInstances>>,
    alive: Extract<Query<(), With<FacetInstances>>>,
    mut bulk: ResMut<BulkInstances>,
) {
    let bulk = &mut *bulk;
    for entity in removed.read() {
        if !alive.contains(entity)
            && let Some(batch) = bulk.batches.remove(&entity)
        {
            bulk.release(batch.range);
        }
    }
    for (entity, source, visibility, far) in &changed {
        let before = bulk.batches.get(&entity);
        let range = before.map_or(0..0, |b| b.range.clone());
        let fresh = before.is_none_or(|b| !Arc::ptr_eq(&b.source.instances, &source.instances));
        bulk.batches.insert(
            entity,
            Batch {
                source: source.clone(),
                hidden: far.map(|far| far.hidden.clone()).unwrap_or_default(),
                visible: visibility.get(),
                range,
                bounds: None,
                max_draw_distance: 0.0,
                motion: Motion::default(),
                fresh,
            },
        );
        bulk.changed.push(entity);
    }
}

impl BulkInstances {
    /// Where the instances of each visible batch sit in the buffer (selection outline).
    pub(crate) fn batch_ranges(&self) -> Vec<(Entity, Range<u32>)> {
        self.batches.iter().filter(|(_, batch)| batch.visible).map(|(entity, batch)| (*entity, batch.range.clone())).collect()
    }

    fn release(&mut self, range: Range<u32>) {
        if !range.is_empty() {
            self.mirror[range.start as usize..range.end as usize].fill(EMPTY);
            self.dirty.push(range.clone());
            self.free.free(range);
        }
    }

    /// Whether the meshes got other numbers since the last call.
    pub(crate) fn take_renumbered(&mut self) -> bool {
        std::mem::take(&mut self.renumbered)
    }

    /// Instances of the buffer that stay, including 0.
    pub(crate) fn len(&self) -> u32 {
        self.mirror.len() as u32
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.batches.is_empty() && self.settled.is_empty()
    }

    /// An instance that stands still is written once. False: it does not fit.
    pub(crate) fn settle(&mut self, still: super::settled::Still) -> bool {
        let mut end = self.mirror.len() as u32;
        let settled = self.settled.settle(still, &mut self.free, &mut end, self.limit);
        if end as usize > self.mirror.len() {
            self.mirror.resize(end as usize, EMPTY);
        }
        settled
    }

    /// An instance moves, or is gone. Returns how it was if it stood still.
    pub(crate) fn lift(&mut self, entity: Entity) -> Option<super::settled::Still> {
        self.settled.lift(entity, &mut self.free)
    }

    /// The materials in use, with those that have just come. Some may be there more than once,
    /// or for nobody any more.
    pub(crate) fn materials(&self) -> impl Iterator<Item = InstanceMaterial> + '_ {
        let new = self.changed.iter().filter_map(|id| self.batches.get(id)).map(|batch| batch.source.instance_material());
        self.materials.iter().chain(&self.settled.new_materials).copied().chain(new)
    }

    /// Room for a material among those that stay.
    fn keep_material(&mut self, material: InstanceMaterial) {
        if self.materials.contains(&material) {
            return;
        }
        let used = |material: &InstanceMaterial| self.settled.uses(material) || self.batches.values().any(|batch| batch.source.instance_material() == *material);
        match self.materials.iter().position(|material| !used(material)) {
            Some(place) => self.materials[place] = material,
            None => self.materials.push(material),
        }
    }

    /// Something of what stays moves without going anywhere: the wind bends it, or its material
    /// waves it.
    pub(crate) fn sways(&self) -> bool {
        self.settled.sways() || self.batches.values().any(|batch| !batch.range.is_empty() && (batch.source.wind > 0.0 || batch.motion.by_itself))
    }

    pub(crate) fn buffer(&self) -> Option<&Buffer> {
        self.buffer.as_ref()
    }

    /// Updates the part that stays and prepares room for `dynamic` instances of the
    /// frame, which are to be written from position [`Self::len`] onward.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &mut self,
        dynamic: u32,
        time: [f32; 2],
        wind: [f32; 4],
        main_camera: Option<Vec3>,
        gpu: &FacetGpuMeshes,
        materials: &mut super::material::FacetMaterials,
        extracted_materials: &ExtractedMaterials,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) {
        if self.revision != gpu.revision() {
            self.revision = gpu.revision();
            self.renumbered = true;
            self.changed = self.batches.keys().copied().collect();
            self.settled.renumber();
        }
        self.changed.append(&mut self.shifted);
        self.settled.follow_motions(extracted_materials);
        // Detect live edits to a graph material's motion so bounds and flags stay in sync.
        for (&id, batch) in &self.batches {
            if !batch.range.is_empty() {
                let mat = batch.source.instance_material();
                if extracted_materials.motion(&mat) != batch.motion {
                    self.changed.push(id);
                }
            }
        }
        if self.is_empty() && self.changed.is_empty() && self.mirror.len() > 1 {
            // Nothing stays: the memory is freed.
            *self = Self {
                revision: self.revision,
                limit: self.limit,
                prev_wind: wind,
                wind_phase: self.wind_phase,
                renumbered: self.renumbered,
                ..default()
            };
        }
        let mut changed = std::mem::take(&mut self.changed);
        changed.sort();
        changed.dedup();
        for id in &changed {
            let Some(batch) = self.batches.get(id) else { continue };
            let material = batch.source.instance_material();
            self.keep_material(material);
        }
        for material in std::mem::take(&mut self.settled.new_materials) {
            if self.settled.uses(&material) {
                self.keep_material(material);
            }
        }
        for &material in &self.materials {
            materials.slot(material);
        }
        let limit = (device.limits().max_storage_buffer_binding_size as u64 / size_of::<GpuInstance>() as u64) as u32;
        // The instances that settle leave room for those that are written at every frame.
        self.limit = limit.saturating_sub(dynamic).max(limit / 2);
        for range in std::mem::take(&mut self.free.emptied) {
            self.mirror[range.start as usize..range.end as usize].fill(EMPTY);
            self.dirty.push(range);
        }
        for id in changed {
            let Some(batch) = self.batches.get_mut(&id) else { continue };
            let old = std::mem::replace(&mut batch.range, 0..0);
            let fresh = std::mem::take(&mut batch.fresh);
            let source = batch.source.clone();
            let mesh = if batch.visible { gpu.mesh_index(source.asset.id(), source.mesh) } else { None };
            let count = if mesh.is_some() { source.instances.len() as u32 } else { 0 };
            let range = if count == old.end - old.start && count > 0 {
                old
            } else {
                self.release(old);
                if count == 0 {
                    if let Some(batch) = self.batches.get_mut(&id) {
                        batch.bounds = None;
                        batch.max_draw_distance = 0.0;
                    }
                    continue;
                }
                let range = self.free.allocate(count, self.mirror.len() as u32);
                if range.end.saturating_add(dynamic) > limit {
                    warn_once!("Facet: too many foliage instances for this GPU, some are not drawn");
                    self.free.free(range);
                    continue;
                }
                if range.end as usize > self.mirror.len() {
                    // It grows in steps: the rest of the buffer rarely moves.
                    self.mirror.resize(range.end as usize, EMPTY);
                }
                range
            };
            let mat = source.instance_material();
            let material = materials.slot(mat);
            let motion = extracted_materials.motion(&mat);
            let relief = source.on_ground.relief.max(0.0);
            let wind_bits = ((source.wind.clamp(0.0, 7.96875) * 32.0).round() as u32).min(0x00ff);
            let subsurface_bits = ((source.subsurface.clamp(0.0, 1.0) * 15.0).round() as u32).min(0x0f) << 8;
            let variation_bits = ((source.color_variation.clamp(0.0, 0.5) * 30.0).round() as u32).min(0x0f) << 12;
            let flags = wind_bits | subsurface_bits | variation_bits | motion_flags(motion, relief) | ground_flags(source.on_ground) | if source.cast_shadows { 0 } else { NO_SHADOW };
            let moved = motion.margin + relief;
            let wind_margin = if source.wind > 0.0 { (source.wind * 2.0).clamp(0.5, 4.0) } else { 0.0 };
            let mesh_aabb = mesh.and_then(|idx| gpu.mesh_aabb(idx));
            let mut bmin = Vec3::splat(f32::INFINITY);
            let mut bmax = Vec3::splat(f32::NEG_INFINITY);
            let mut max_draw = 0.0f32;
            let mut unlimited = false;
            let mut shifted = false;
            let rows = &mut self.mirror[range.start as usize..range.end as usize];
            for (row, instance) in rows.iter_mut().zip(source.instances.iter()) {
                if instance.draw_distance <= 0.0 {
                    unlimited = true;
                } else {
                    max_draw = max_draw.max(instance.draw_distance);
                }
                if let Some((low, high)) = mesh_aabb {
                    let (low, high) = world_aabb(&instance.world_from_local, low, high);
                    bmin = bmin.min(low);
                    bmax = bmax.max(high);
                }
                let mut world_from_local = Mat4::from(instance.world_from_local).to_cols_array_2d();
                // The places of a matrix that are always zero.
                world_from_local[0][3] = instance.foot.offset.x;
                world_from_local[1][3] = instance.foot.offset.y;
                world_from_local[2][3] = instance.foot.steep;
                let mut local_from_world = Mat4::from(instance.world_from_local.inverse()).to_cols_array_2d();
                local_from_world[0][3] = instance.foot.tall;
                let shift = if fresh { instance.shift } else { Vec3::ZERO };
                shifted |= shift != Vec3::ZERO;
                for axis in 0..3 {
                    local_from_world[axis + 1][3] = shift[axis];
                }
                *row = GpuInstance {
                    world_from_local,
                    local_from_world,
                    mesh: mesh.unwrap_or(NO_MESH),
                    _pad: [material, instance.draw_distance.to_bits(), flags],
                };
            }
            hide(rows, self.batches.get(&id).map(|batch| batch.hidden.as_slice()).unwrap_or_default());
            let expand = Vec3::splat(moved + wind_margin);
            let bounds = bmin.is_finite().then_some((bmin - expand, bmax + expand));
            self.dirty.push(range.clone());
            if shifted {
                self.shifted.push(id);
            }
            if let Some(batch) = self.batches.get_mut(&id) {
                batch.range = range;
                batch.bounds = bounds;
                batch.max_draw_distance = if unlimited { 0.0 } else { max_draw };
                batch.motion = motion;
            }
        }

        self.settled.write(&mut self.mirror, &mut self.dirty, gpu, extracted_materials, |material| materials.slot(material));

        let row = size_of::<GpuInstance>() as u64;
        let wanted = (self.mirror.len() as u64 + dynamic as u64).max(64) * row;
        if self.buffer.as_ref().is_none_or(|b| b.size() < wanted) {
            let size = (wanted * 3 / 2 / row * row).min(limit as u64 * row).max(wanted);
            self.buffer = Some(device.create_buffer(&BufferDescriptor {
                label: Some("facet_instances"),
                size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
            self.dirty = vec![0..self.mirror.len() as u32];
        }
        // Instance 0: global per-frame uniform slot (time, phase of the swaying, current/previous weather wind, main camera).
        let (phase, previous_phase) = advance_phase(&mut self.wind_phase, wind, time[0] - time[1]);
        self.mirror[0].world_from_local[0] = [time[0], time[1], phase, previous_phase];
        self.mirror[0].world_from_local[1] = wind;
        self.mirror[0].world_from_local[2] = self.prev_wind;
        self.mirror[0].local_from_world[0] = match main_camera {
            Some(c) => [c.x, c.y, c.z, 1.0],
            None => [0.0; 4],
        };
        self.prev_wind = wind;
        self.dirty.push(0..1);
        let Some(buffer) = &self.buffer else { return };
        // A write for each stretch: pages that are one after the other go together.
        let dirty = std::mem::take(&mut self.dirty).into_iter().map(|range| (range.start, range.end - range.start)).collect();
        for (start, count) in coalesce_ranges(dirty) {
            let range = start..start + count;
            queue.write_buffer(
                buffer,
                range.start as u64 * row,
                bytemuck::cast_slice(&self.mirror[range.start as usize..range.end as usize]),
            );
        }
    }

    /// Coalesced GPU instance ranges `(first, count)` of bulk batches visible to
    /// a view (`frustum_planes`: 5 for cameras, 4 for shadow views). When
    /// `shadows_only` is true, non-shadow-casting batches (e.g. grass) are
    /// skipped entirely on the CPU before dispatching `cull_instances`.
    pub(crate) fn visible_ranges(
        &self,
        clip_from_world: Mat4,
        frustum_planes: usize,
        camera_pos: Vec3,
        shadows_only: bool,
    ) -> Vec<(u32, u32)> {
        let planes = extract_frustum_planes(clip_from_world, frustum_planes);
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for batch in self.batches.values() {
            if !batch.visible || batch.range.is_empty() {
                continue;
            }
            if shadows_only && !batch.source.cast_shadows {
                continue;
            }
            if let Some((min, max)) = batch.bounds {
                if batch.max_draw_distance > 0.0 {
                    let closest = camera_pos.clamp(min, max);
                    if closest.distance_squared(camera_pos) > batch.max_draw_distance * batch.max_draw_distance {
                        continue;
                    }
                }
                if !aabb_in_planes(min, max, &planes) {
                    continue;
                }
            }
            ranges.push((batch.range.start, batch.range.end - batch.range.start));
        }
        ranges.extend(self.settled.ranges().filter(|(_, low, high)| aabb_in_planes(*low, *high, &planes)).map(|(first, ..)| (first, PAGE)));
        coalesce_ranges(ranges)
    }
}

/// Nothing is drawn of these stretches; the rest stays where it is in the buffer.
fn hide(rows: &mut [GpuInstance], hidden: &[Range<u32>]) {
    for stretch in hidden {
        let end = (stretch.end as usize).min(rows.len());
        rows[(stretch.start as usize).min(end)..end].fill(EMPTY);
    }
}

/// The box of a mesh, around it as it stands in the world.
pub(crate) fn world_aabb(world_from_local: &Affine3A, low: Vec3, high: Vec3) -> (Vec3, Vec3) {
    let half = 0.5 * (high - low);
    let center = world_from_local.transform_point3(0.5 * (low + high));
    let m = world_from_local.matrix3;
    let extent = Vec3::from(m.x_axis.abs() * half.x + m.y_axis.abs() * half.y + m.z_axis.abs() * half.z);
    (center - extent, center + extent)
}

/// Moves the swaying of the plants on by one frame: its phase now and in the previous
/// frame, in seconds at the pace of a calm day. A stronger wind sways faster, and the
/// pace changes all the time with the gusts: it must be summed frame by frame, because
/// `time * pace` jumps more and more the longer the game has been running.
fn advance_phase(phase: &mut f64, wind: [f32; 4], delta: f32) -> (f32, f32) {
    // Every sine of `place_with` has a whole number of periods in this time.
    const PERIOD: f64 = 20.0 * std::f64::consts::PI;
    let speed = if wind[3] > 0.5 { Vec2::new(wind[0], wind[1]).length() } else { 3.0 };
    let step = f64::from(delta.max(0.0)) * f64::from(1.0 + (speed * 0.06).min(1.2));
    *phase = (*phase + step) % PERIOD;
    (*phase as f32, (*phase - step) as f32)
}

/// Extracts `count` (4 or 5) frustum planes from `clip_from_world` in Bevy's
/// reverse-Z infinite-projection convention (Left, Right, Bottom, Top, Near).
fn extract_frustum_planes(clip_from_world: Mat4, count: usize) -> Vec<Vec4> {
    let r0 = clip_from_world.row(0);
    let r1 = clip_from_world.row(1);
    let r2 = clip_from_world.row(2);
    let r3 = clip_from_world.row(3);
    let all = [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r3 - r2];
    all.into_iter().take(count.min(all.len())).collect()
}

fn aabb_in_planes(min: Vec3, max: Vec3, planes: &[Vec4]) -> bool {
    let center = 0.5 * (min + max);
    let half = 0.5 * (max - min);
    for plane in planes {
        let n = plane.truncate();
        if n.dot(center) + plane.w + n.abs().dot(half) < 0.0 {
            return false;
        }
    }
    true
}

fn coalesce_ranges(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_unstable_by_key(|&(start, _)| start);
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
    for (start, count) in ranges {
        if count == 0 {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && last.0 + last.1 >= start
        {
            last.1 = last.1.max(start + count - last.0);
        } else {
            merged.push((start, count));
        }
    }
    merged
}

/// Free ranges inside the part that stays.
#[derive(Default)]
pub(crate) struct RangeAllocator {
    free: Vec<Range<u32>>,
    /// Pages of [`Settled`] left empty, to be written so.
    pub(crate) emptied: Vec<Range<u32>>,
}

impl RangeAllocator {
    /// The first hole that is enough, or at the end (`end`).
    pub(crate) fn allocate(&mut self, count: u32, end: u32) -> Range<u32> {
        if let Some(i) = self.free.iter().position(|r| r.end - r.start >= count) {
            let start = self.free[i].start;
            self.free[i].start += count;
            if self.free[i].is_empty() {
                self.free.remove(i);
            }
            return start..start + count;
        }
        // The last hole, if it touches the end, already provides part of the room.
        let start = match self.free.last() {
            Some(last) if last.end == end => self.free.pop().map_or(end, |r| r.start),
            _ => end,
        };
        start..start + count
    }

    #[cfg(test)]
    pub(crate) fn is_full(&self) -> bool {
        self.free.is_empty()
    }

    pub(crate) fn free(&mut self, range: Range<u32>) {
        let i = self.free.partition_point(|r| r.start < range.start);
        self.free.insert(i, range);
        if i + 1 < self.free.len() && self.free[i].end == self.free[i + 1].start {
            self.free[i].end = self.free[i + 1].end;
            self.free.remove(i + 1);
        }
        if i > 0 && self.free[i - 1].end == self.free[i].start {
            self.free[i - 1].end = self.free[i].end;
            self.free.remove(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::CameraProjection;

    /// The fields of `flags` never touch one another, however large what they are given.
    #[test]
    fn the_flags_of_an_instance_do_not_overlap() {
        assert_eq!(ground_flags(OnGround::default()), 0);
        let still = |margin| motion_flags(Motion { margin, by_itself: false }, 0.0);
        let margin = motion_flags(Motion { margin: 1e9, by_itself: true }, 0.0);
        let blend = ground_flags(OnGround { relief: 0.0, blend: 99.0 });
        let relief = ground_flags(OnGround { relief: 0.2, blend: 0.0 });
        assert_eq!((margin, relief), (0x03ff_0000, ON_RELIEF));
        // Tenths of a metre, up to a metre and a half.
        assert_eq!(blend, 15 << 26);
        assert_eq!(ground_flags(OnGround { relief: 0.0, blend: 0.35 }) >> 26, 4);
        assert_eq!(margin & blend | margin & relief | blend & relief | (margin | blend | relief) & NO_SHADOW, 0);
        assert_eq!((margin | blend | relief) & 0xffff, 0, "wind, subsurface and colour are below");
        // Rounded up: what moves by less than a step still moves.
        assert_eq!(still(0.01) >> 16, 1);
        assert_eq!((still(1e9), margin ^ still(1e9)), (0x01ff_0000, MOVES_ITSELF));
        // As `moved` reads it: never less than asked for, up to the most a material may ask.
        for metres in [0.0, 0.05, 1.0, 25.55, 25.6, 25.7, 51.2, 99.9, 100.0, 127.0] {
            let steps = (still(metres) >> 16) as f32;
            let read = if steps <= 256.0 { steps * 0.1 } else { 25.6 + (steps - 256.0) * 0.4 };
            assert!(read >= metres - 1e-4 && read <= metres + 0.4001, "{metres} is read as {read}");
        }
    }

    #[test]
    fn hidden_copies_leave_the_others_where_they_are() {
        let mut rows = [GpuInstance { mesh: 7, ..EMPTY }; 6];
        hide(&mut rows, &[1..3, 5..9, 20..30]);
        assert_eq!(rows.map(|row| row.mesh), [7, NO_MESH, NO_MESH, 7, 7, NO_MESH]);
    }

    #[test]
    fn freed_ranges_are_reused_and_merged() {
        let mut a = RangeAllocator::default();
        let mut end = 1;
        let mut take = |a: &mut RangeAllocator, n: u32| {
            let r = a.allocate(n, end);
            end = end.max(r.end);
            r
        };
        let (x, y, z) = (take(&mut a, 10), take(&mut a, 5), take(&mut a, 7));
        assert_eq!((x.clone(), y.clone(), z.clone()), (1..11, 11..16, 16..23));
        a.free(x);
        a.free(y);
        assert_eq!(a.free, [1..16]);
        assert_eq!(take(&mut a, 12), 1..13);
        a.free(z);
        assert_eq!(a.free, [13..23]);
        // Not enough: it is extended from the hole at the end.
        assert_eq!(take(&mut a, 20), 13..33);
        assert!(a.free.is_empty());
    }

    #[test]
    fn extract_systems_have_no_access_conflicts() {
        let mut world = World::new();
        world.insert_resource(bevy::render::MainWorld::default());
        IntoSystem::into_system(extract_bulk).initialize(&mut world);
        IntoSystem::into_system(extract_wind).initialize(&mut world);
    }

    #[test]
    fn visible_ranges_cull_shadows_frustum_and_distance_and_coalesce() {
        // Camera at origin looking along +X (Oxide axes: X forward, Y right, Z up),
        // reverse-Z infinite perspective.
        let view_from_world = Transform::from_translation(Vec3::ZERO).looking_to(Vec3::X, Vec3::Z).to_matrix().inverse();
        let clip_from_view = bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 16.0 / 9.0,
            near: 0.1,
            ..default()
        }
        .get_clip_from_view();
        let clip_from_world = clip_from_view * view_from_world;

        let make_batch = |range: Range<u32>, min: Vec3, max: Vec3, cast_shadows: bool, max_draw_distance: f32| Batch {
            source: FacetInstances {
                asset: Handle::default(),
                mesh: 0,
                material: Handle::default(),
                graph_material: None,
                instances: Arc::new(Vec::new()),
                cast_shadows,
                wind: 0.0,
                color_variation: 0.0,
                subsurface: 0.0,
                on_ground: OnGround::default(),
            },
            hidden: Vec::new(),
            visible: true,
            range,
            bounds: Some((min, max)),
            max_draw_distance,
            motion: Motion::default(),
            fresh: false,
        };

        let mut bulk = BulkInstances::default();
        // Batch 1: grass in front at +20 m (no shadows), range 1..101
        bulk.batches.insert(Entity::from_bits(1), make_batch(1..101, Vec3::new(18.0, -2.0, -1.0), Vec3::new(22.0, 2.0, 1.0), false, 90.0));
        // Batch 2: trees in front at +30 m (casts shadows), range 101..121 (adjacent to batch 1)
        bulk.batches.insert(Entity::from_bits(2), make_batch(101..121, Vec3::new(28.0, -3.0, 0.0), Vec3::new(32.0, 3.0, 8.0), true, 0.0));
        // Batch 3: trees behind camera at -40 m (casts shadows), range 121..141
        bulk.batches.insert(Entity::from_bits(3), make_batch(121..141, Vec3::new(-42.0, -3.0, 0.0), Vec3::new(-38.0, 3.0, 8.0), true, 0.0));
        // Batch 4: distant grass at +150 m beyond draw_distance 90 m, range 141..241
        bulk.batches.insert(Entity::from_bits(4), make_batch(141..241, Vec3::new(148.0, -2.0, 0.0), Vec3::new(152.0, 2.0, 1.0), false, 90.0));

        // Main view: batches 1 and 2 survive and coalesce into a single (1, 120) dispatch.
        assert_eq!(bulk.visible_ranges(clip_from_world, 5, Vec3::ZERO, false), vec![(1, 120)]);
        // Shadow view: grass batch 1 is skipped on CPU; only shadow-casting batch 2 survives.
        assert_eq!(bulk.visible_ranges(clip_from_world, 4, Vec3::ZERO, true), vec![(101, 20)]);
    }

    /// How fast each wave of `bend` in the shader goes.
    fn paces() -> Vec<f32> {
        let shader = include_str!("shaders/facet.wesl");
        let bend = &shader[shader.find("fn bend(").unwrap()..shader.find("fn place(").unwrap()];
        let mut paces: Vec<f32> = bend
            .split("sin(sway * ")
            .skip(1)
            .filter_map(|rest| rest.split([' ', ')']).next()?.parse().ok())
            .collect();
        let choice = bend.split("let pace = select(").nth(1).unwrap().split(", tall").next().unwrap();
        paces.extend(choice.split(", ").map(|pace| pace.parse::<f32>().unwrap()));
        paces
    }

    #[test]
    fn every_wave_of_the_wind_starts_again_with_its_phase() {
        let paces = paces();
        assert!(paces.len() >= 7, "{paces:?}");
        for pace in paces {
            assert!((pace * 10.0 - (pace * 10.0).round()).abs() < 1e-4, "{pace}: the plants would jump every minute");
        }
    }

    #[test]
    fn gusts_do_not_shake_the_plants_after_hours_of_play() {
        let mut phase = 0.0;
        let dt = 1.0 / 60.0;
        let mut last: Option<f32> = None;
        for frame in 0..(3 * 3600 * 60) {
            let time = frame as f32 * dt;
            let (now, before) = advance_phase(&mut phase, [8.0 + 2.0 * (time * 0.6).sin(), 0.0, 1.0, 1.0], dt);
            // At most 2.2 times the pace of a calm day, whatever the time.
            assert!(now - before > dt * 0.99 && now - before <= dt * 2.21, "{} at {time} s", now - before);
            if let Some(last) = last {
                // The same pose as the one drawn in the previous frame.
                for pace in paces() {
                    let (a, b): (f32, f32) = ((before * pace).sin(), (last * pace).sin());
                    assert!((a - b).abs() < 1e-3, "{pace}: {a} {b}");
                }
            }
            last = Some(now);
        }
    }
}
