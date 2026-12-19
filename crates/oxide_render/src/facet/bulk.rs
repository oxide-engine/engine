//! Bulk instances: thousands of still copies of the same mesh (the
//! vegetation) in a single entity.
//!
//! Normal instances are re-copied to the GPU every frame; these sit in a
//! part of the buffer that stays, and are written only when a block changes.
//! Instance 0 is not drawn: it brings the time to the shaders, for the wind.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use bevy::asset::AssetId;
use bevy::math::{Affine3A, Mat4};
use bevy::prelude::*;
use bevy::render::Extract;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};

use super::asset::FacetAsset;
use super::render::{FacetGpuMeshes, GpuInstance, NO_MESH};

/// Copies of a mesh, in world space: the transform of the entity does not matter.
#[derive(Component, Clone)]
#[require(Transform, Visibility)]
pub struct FacetInstances {
    pub asset: Handle<FacetAsset>,
    pub mesh: u32,
    pub material: Handle<StandardMaterial>,
    pub instances: Arc<Vec<BulkInstance>>,
    pub cast_shadows: bool,
    /// How much the wind bends them (0 = still, up to 60).
    pub wind: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct BulkInstance {
    pub world_from_local: Affine3A,
    /// Distance from the camera beyond which it is not drawn (0 = always).
    pub draw_distance: f32,
}

/// In the instances' `flags`: no shadow.
const NO_SHADOW: u32 = 1 << 31;

struct Batch {
    source: FacetInstances,
    visible: bool,
    range: Range<u32>,
}

#[derive(Resource)]
pub(crate) struct BulkInstances {
    batches: HashMap<Entity, Batch>,
    /// Blocks to rewrite on the GPU.
    changed: Vec<Entity>,
    free: RangeAllocator,
    /// Copy in RAM of the part that stays, for when the buffer grows.
    mirror: Vec<GpuInstance>,
    dirty: Vec<Range<u32>>,
    /// Plant materials: always first, so their index does not change.
    materials: Vec<AssetId<StandardMaterial>>,
    revision: u64,
    buffer: Option<Buffer>,
}

impl Default for BulkInstances {
    fn default() -> Self {
        Self {
            batches: default(),
            changed: default(),
            free: RangeAllocator::default(),
            mirror: vec![EMPTY],
            dirty: default(),
            materials: default(),
            revision: 0,
            buffer: None,
        }
    }
}

const EMPTY: GpuInstance = GpuInstance { world_from_local: [[0.0; 4]; 4], local_from_world: [[0.0; 4]; 4], mesh: NO_MESH, _pad: [0; 3] };

pub(crate) fn extract_bulk(
    changed: Extract<Query<(Entity, &FacetInstances, &InheritedVisibility), Or<(Changed<FacetInstances>, Changed<InheritedVisibility>)>>>,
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
    for (entity, source, visibility) in &changed {
        let range = bulk.batches.get(&entity).map_or(0..0, |b| b.range.clone());
        bulk.batches.insert(entity, Batch { source: source.clone(), visible: visibility.get(), range });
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

    /// Instances of the buffer that stay, including 0.
    pub(crate) fn len(&self) -> u32 {
        self.mirror.len() as u32
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }

    pub(crate) fn buffer(&self) -> Option<&Buffer> {
        self.buffer.as_ref()
    }

    /// Updates the part that stays and prepares room for `dynamic` instances of the
    /// frame, which are to be written from position [`Self::len`] onward.
    pub(crate) fn prepare(
        &mut self,
        dynamic: u32,
        time: [f32; 2],
        gpu: &FacetGpuMeshes,
        materials: &mut super::material::FacetMaterials,
        device: &RenderDevice,
        queue: &RenderQueue,
    ) {
        if self.revision != gpu.revision() {
            self.revision = gpu.revision();
            self.changed = self.batches.keys().copied().collect();
        }
        if self.batches.is_empty() && self.changed.is_empty() && self.mirror.len() > 1 {
            // No plants: the memory is freed.
            *self = Self { revision: self.revision, ..default() };
        }
        let mut changed = std::mem::take(&mut self.changed);
        changed.sort();
        changed.dedup();
        for id in &changed {
            let Some(batch) = self.batches.get(id) else { continue };
            let material = batch.source.material.id();
            if !self.materials.contains(&material) {
                self.materials.push(material);
            }
        }
        for &material in &self.materials {
            materials.slot(super::material::InstanceMaterial::Standard(material));
        }
        let limit = (device.limits().max_storage_buffer_binding_size as u64 / size_of::<GpuInstance>() as u64) as u32;
        for id in changed {
            let Some(batch) = self.batches.get_mut(&id) else { continue };
            let old = std::mem::replace(&mut batch.range, 0..0);
            let source = batch.source.clone();
            let mesh = if batch.visible { gpu.mesh_index(source.asset.id(), source.mesh) } else { None };
            let count = if mesh.is_some() { source.instances.len() as u32 } else { 0 };
            let range = if count == old.end - old.start && count > 0 {
                old
            } else {
                self.release(old);
                if count == 0 {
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
            let material = materials.slot(super::material::InstanceMaterial::Standard(source.material.id()));
            let flags = ((source.wind.clamp(0.0, 60.0) * 1024.0) as u32).min(0xffff) | if source.cast_shadows { 0 } else { NO_SHADOW };
            let rows = &mut self.mirror[range.start as usize..range.end as usize];
            for (row, instance) in rows.iter_mut().zip(source.instances.iter()) {
                *row = GpuInstance {
                    world_from_local: Mat4::from(instance.world_from_local).to_cols_array_2d(),
                    local_from_world: Mat4::from(instance.world_from_local.inverse()).to_cols_array_2d(),
                    mesh: mesh.unwrap_or(NO_MESH),
                    _pad: [material, instance.draw_distance.to_bits(), flags],
                };
            }
            self.dirty.push(range.clone());
            if let Some(batch) = self.batches.get_mut(&id) {
                batch.range = range;
            }
        }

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
        // Instance 0: time of this frame and of the previous one.
        self.mirror[0].world_from_local[0] = [time[0], time[1], 0.0, 0.0];
        self.dirty.push(0..1);
        let Some(buffer) = &self.buffer else { return };
        for range in self.dirty.drain(..) {
            queue.write_buffer(
                buffer,
                range.start as u64 * row,
                bytemuck::cast_slice(&self.mirror[range.start as usize..range.end as usize]),
            );
        }
    }
}

/// Free ranges inside the part that stays.
#[derive(Default)]
struct RangeAllocator {
    free: Vec<Range<u32>>,
}

impl RangeAllocator {
    /// The first hole that is enough, or at the end (`end`).
    fn allocate(&mut self, count: u32, end: u32) -> Range<u32> {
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

    fn free(&mut self, range: Range<u32>) {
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
}
