//! The objects and the cards of the scene as the shaders read them, each one always in the same
//! place: when something moves, only its part is written again and sent to the graphics card.

use std::ops::Range;
use std::sync::Arc;

use bevy::ecs::entity::EntityHashMap;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use bytemuck::{Pod, Zeroable};

use super::core::bvh::Aabb;
use super::core::cards::Card;
use super::core::mesh_sdf::BRICK_UNIQUE;
use super::scene::SdfInstance;
use super::sdf::MeshData;
use super::sdf_gpu::{COMPOSE_CELLS, GLOBAL_RESOLUTION, GpuAsset};
use super::surface_cache::CardState;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Pod, Zeroable)]
pub(super) struct GpuObject {
    world_to_volume: [f32; 16],
    volume_to_world: [f32; 16],
    sphere: [f32; 4],
    info: [u32; 4],
    scale: [f32; 4],
}

/// A card of the surface cache, per instance (mesh space).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Pod, Zeroable)]
pub(super) struct GpuCard {
    /// xyz: centre; w: direction (0..5).
    center_direction: [f32; 4],
    /// w: index of the object (bits of a u32).
    extent: [f32; 4],
    /// Atlas rectangle: x, y, w, h; h = 0 if the card is not captured.
    atlas: [u32; 4],
}

/// Object on the CPU side, for the composition of the global field.
#[derive(Clone)]
pub(super) struct CpuObject {
    /// Box of the volume in the world (for the composition grid).
    world_min: Vec3,
    world_max: Vec3,
    /// To discard the objects far from the surface in a cell (R05-05).
    local_from_world: Mat4,
    world_from_local: Mat4,
    scale_min: f32,
    sdf: Arc<MeshData>,
    /// The chunk of the mesh of this object.
    chunk: usize,
}

/// Where an object was, and with what shape, when its cells were looked for.
#[derive(Clone)]
struct Looked {
    world_from_local: Mat4,
    shape: (Arc<MeshData>, usize),
}

impl CpuObject {
    fn looked(&self) -> Looked {
        Looked { world_from_local: self.world_from_local, shape: (self.sdf.clone(), self.chunk) }
    }

    /// Whether it has the same shape, with no point farther than `room` from where it was. In
    /// a box the point that goes farthest is a corner.
    fn moved_less_than(&self, room: f32, before: &Looked) -> bool {
        if !Arc::ptr_eq(&self.sdf, &before.shape.0) || self.chunk != before.shape.1 {
            return false;
        }
        let sdf = &self.sdf.chunks[self.chunk].sdf;
        let (min, max) = (Vec3::from(sdf.volume_min), Vec3::from(sdf.volume_max()));
        (0..8).all(|corner| {
            let corner = Vec3::select(BVec3::new(corner & 1 == 0, corner & 2 == 0, corner & 4 == 0), min, max);
            self.world_from_local.transform_point3(corner).distance_squared(before.world_from_local.transform_point3(corner)) < room * room
        })
    }
}

/// Places in a list, by stretches: one that is left goes to the next that asks for its length.
#[derive(Default)]
struct Room {
    free: HashMap<u32, Vec<u32>>,
    length: u32,
    used: u32,
}

impl Room {
    fn take(&mut self, length: u32) -> u32 {
        self.used += length;
        if let Some(first) = self.free.get_mut(&length).and_then(Vec::pop) {
            return first;
        }
        self.length += length;
        self.length - length
    }

    fn leave(&mut self, first: u32, length: u32) {
        self.used -= length;
        if length > 0 {
            self.free.entry(length).or_default().push(first);
        }
    }

    /// Most of the list is stretches that nobody uses: it is worth making it again.
    fn is_wasteful(&self) -> bool {
        self.length > self.used * 2 + 4096
    }
}

/// An entity that is in the lists.
struct Listed {
    entity: Entity,
    world_from_local: Mat4,
    data: Arc<MeshData>,
    objects: Range<u32>,
    cards: Range<u32>,
    min: Vec3,
    max: Vec3,
}

/// The mesh of an instance as it is in the atlas.
pub(super) struct ListedMesh<'a> {
    pub data: &'a Arc<MeshData>,
    /// The asset of each chunk.
    pub assets: &'a [u32],
}

#[derive(Default)]
pub(super) struct SceneLists {
    places: Vec<Option<Listed>>,
    place_of: EntityHashMap<u32>,
    pub objects: Vec<GpuObject>,
    /// Centre and radius of each object; radius 0 where there is none.
    pub spheres: Vec<Vec4>,
    cpu: Vec<Option<CpuObject>>,
    pub cards: Vec<GpuCard>,
    object_room: Room,
    card_room: Room,
    /// What changed since [`Self::take_changes`].
    changes: Changes,
}

/// What is to be sent to the graphics card, and what the global field has to follow.
#[derive(Default)]
pub(super) struct Changes {
    pub objects: Vec<Range<u32>>,
    pub cards: Vec<Range<u32>>,
    /// The boxes that something left or entered.
    pub boxes: Vec<(Vec3, Vec3)>,
}

impl SceneLists {
    pub fn place_of(&self, entity: Entity) -> Option<usize> {
        self.place_of.get(&entity).map(|place| *place as usize)
    }

    pub fn is_wasteful(&self) -> bool {
        self.object_room.is_wasteful() || self.card_room.is_wasteful()
    }

    pub fn take_changes(&mut self) -> Changes {
        std::mem::take(&mut self.changes)
    }

    /// Writes what is in `place` now: an instance with its mesh and its cards, or nothing.
    pub fn set(&mut self, place: usize, now: Option<(&SdfInstance, ListedMesh, Option<&[(Card, CardState)]>)>, assets: &[GpuAsset]) {
        if place >= self.places.len() {
            self.places.resize_with(place + 1, || None);
        }
        let Some((instance, mesh, states)) = now else { return self.clear(place) };
        let object_count = mesh.assets.len() as u32;
        // The cards of the entity are those of the chunks in a row.
        let card_count: u32 = states.map_or(0, |states| states.len() as u32);
        let same = self.places[place].as_ref().is_some_and(|listed| {
            listed.entity == instance.entity && listed.objects.len() as u32 == object_count && listed.cards.len() as u32 == card_count
        });
        if !same {
            self.clear(place);
        }
        let (objects, cards, before) = match self.places[place].take() {
            Some(listed) => {
                let still = listed.world_from_local == instance.world_from_local && Arc::ptr_eq(&listed.data, mesh.data);
                (listed.objects, listed.cards, Some((listed.min, listed.max, still)))
            }
            None => {
                let first = self.object_room.take(object_count);
                let first_card = self.card_room.take(card_count);
                self.objects.resize(self.object_room.length as usize, GpuObject::zeroed());
                self.spheres.resize(self.object_room.length as usize, Vec4::ZERO);
                self.cpu.resize(self.object_room.length as usize, None);
                self.cards.resize(self.card_room.length as usize, GpuCard::zeroed());
                (first..first + object_count, first_card..first_card + card_count, None)
            }
        };
        self.place_of.insert(instance.entity, place as u32);

        let mut card = cards.start;
        let mut chunk_cards = Vec::with_capacity(mesh.assets.len());
        let mut cards_changed = false;
        for (chunk, object) in mesh.data.chunks.iter().zip(objects.clone()) {
            let count = (chunk.cards.len() as u32).min(cards.end - card);
            chunk_cards.push((card, count));
            for index in card..card + count {
                let (shape, state) = &states.expect("they were counted")[(index - cards.start) as usize];
                let atlas = match (state.rect, state.captured) {
                    (Some(r), true) => [r.x, r.y, r.w, r.h],
                    _ => [0, 0, 0, 0],
                };
                let now = GpuCard {
                    center_direction: [shape.center[0], shape.center[1], shape.center[2], shape.direction as f32],
                    extent: [shape.extent[0], shape.extent[1], shape.extent[2], f32::from_bits(object)],
                    atlas,
                };
                // As bits: the index of an object is no number.
                if bytemuck::bytes_of(&self.cards[index as usize]) != bytemuck::bytes_of(&now) {
                    self.cards[index as usize] = now;
                    cards_changed = true;
                }
            }
            card += count;
        }
        if cards_changed {
            self.changes.cards.push(cards.clone());
        }

        let (mut entity_min, mut entity_max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        if let Some((min, max, true)) = before {
            (entity_min, entity_max) = (min, max);
        } else {
            let m = instance.world_from_local;
            let inverse = m.inverse();
            let scale = m.to_scale_rotation_translation().0.abs();
            // One object per chunk: same transform, distance field and cards of the chunk.
            for (index, ((chunk, &asset_index), object)) in mesh.data.chunks.iter().zip(mesh.assets).zip(objects.clone()).enumerate() {
                let asset = &assets[asset_index as usize];
                let min = Vec3::from_slice(&asset.volume_min_voxel[..3]);
                let bricks = UVec3::from_slice(&asset.bricks_offset[..3]).as_vec3();
                let max = min + bricks * BRICK_UNIQUE as f32 * asset.volume_min_voxel[3];
                let (mut world_min, mut world_max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
                for corner in 0..8 {
                    let p = Vec3::new(
                        if corner & 1 == 0 { min.x } else { max.x },
                        if corner & 2 == 0 { min.y } else { max.y },
                        if corner & 4 == 0 { min.z } else { max.z },
                    );
                    let w = m.transform_point3(p);
                    world_min = world_min.min(w);
                    world_max = world_max.max(w);
                }
                let sphere = m.transform_point3((min + max) * 0.5).extend(((max - min) * 0.5 * scale).length());
                let (first_card, card_count) = chunk_cards.get(index).copied().unwrap_or_default();
                debug_assert!(chunk.cards.len() as u32 == card_count || states.is_none_or(|states| states.len() < mesh.data.cards().count()));
                self.objects[object as usize] = GpuObject {
                    world_to_volume: inverse.to_cols_array(),
                    volume_to_world: m.to_cols_array(),
                    sphere: sphere.to_array(),
                    info: [asset_index, first_card, card_count, 0],
                    scale: [scale.min_element(), scale.max_element(), 0.0, 0.0],
                };
                self.spheres[object as usize] = sphere;
                self.cpu[object as usize] = Some(CpuObject {
                    world_min,
                    world_max,
                    local_from_world: inverse,
                    world_from_local: m,
                    scale_min: scale.min_element(),
                    sdf: mesh.data.clone(),
                    chunk: index,
                });
                entity_min = entity_min.min(world_min);
                entity_max = entity_max.max(world_max);
            }
            self.changes.objects.push(objects.clone());
            self.changes.boxes.extend(before.map(|(min, max, _)| (min, max)));
            self.changes.boxes.push((entity_min, entity_max));
        }
        self.places[place] = Some(Listed {
            entity: instance.entity,
            world_from_local: instance.world_from_local,
            data: mesh.data.clone(),
            objects,
            cards,
            min: entity_min,
            max: entity_max,
        });
    }

    fn clear(&mut self, place: usize) {
        let Some(listed) = self.places[place].take() else { return };
        // It may already have another place.
        if self.place_of.get(&listed.entity) == Some(&(place as u32)) {
            self.place_of.remove(&listed.entity);
        }
        for object in listed.objects.clone() {
            self.objects[object as usize] = GpuObject::zeroed();
            self.spheres[object as usize] = Vec4::ZERO;
            self.cpu[object as usize] = None;
        }
        for card in listed.cards.clone() {
            self.cards[card as usize] = GpuCard::zeroed();
        }
        self.object_room.leave(listed.objects.start, listed.objects.len() as u32);
        self.card_room.leave(listed.cards.start, listed.cards.len() as u32);
        self.changes.objects.push(listed.objects);
        self.changes.cards.push(listed.cards);
        self.changes.boxes.push((listed.min, listed.max));
    }

    /// The 8×8 tiles of the captured cards: 24 bits of card index, 4+4 of tile.
    pub fn tiles(&self, out: &mut Vec<u32>) {
        out.clear();
        for (index, card) in self.cards.iter().enumerate() {
            for ty in 0..card.atlas[3] / 8 {
                for tx in 0..card.atlas[2] / 8 {
                    out.push(((index as u32) << 8) | (ty << 4) | tx);
                }
            }
        }
    }

    /// The objects as the grids of the global field see them.
    pub fn objects_seen(&self) -> &[Option<CpuObject>] {
        &self.cpu
    }
}

/// Ranges in order, those close together joined: a copy costs more than a few places too many.
pub(super) fn joined(mut ranges: Vec<Range<u32>>, gap: u32) -> Vec<Range<u32>> {
    ranges.retain(|range| !range.is_empty());
    ranges.sort_unstable_by_key(|range| range.start);
    let mut out: Vec<Range<u32>> = Vec::new();
    for range in ranges {
        match out.last_mut() {
            Some(last) if range.start <= last.end + gap => last.end = last.end.max(range.end),
            _ => out.push(range),
        }
    }
    out
}

/// How far an object can go before its cells are looked for again, in cells: they are those it
/// could see from there too.
const GRID_MARGIN: f32 = 0.1;

/// Layers of cells, from the bottom to the top, that one task fills.
const GRID_LAYERS_PER_TASK: u32 = 2;
const CELLS: usize = (COMPOSE_CELLS * COMPOSE_CELLS * COMPOSE_CELLS) as usize;

/// Which objects each cell of a clipmap can see.
#[derive(Clone, Default)]
pub(super) struct ObjectGrid {
    /// Centre and half extent; None before the first time.
    at: Option<(Vec3, f32)>,
    /// The objects of each cell, in order.
    cells: Vec<Vec<u32>>,
    /// The cells of each object when the grid was made, one object after the other, and
    /// where those of each begin.
    cells_of: Vec<u16>,
    starts: Vec<u32>,
    /// Those of the objects that changed since, and what they were when they were looked for.
    since: HashMap<u32, (Option<Looked>, Vec<u16>)>,
    /// (start, count) per cell, and the indices one after the other.
    pub ranges: Vec<u32>,
    pub flat: Vec<u32>,
}

/// Brings the grids to `places` (centre and half extent), where `changed` are the objects that
/// moved, came or went: whether something is different in one of them. A grid that moves is made
/// again, by all the threads: with three thousand objects one took fifteen milliseconds.
pub(super) fn update_grids(grids: &mut [ObjectGrid], objects: &[Option<CpuObject>], places: &[(Vec3, f32)], changed: &[Range<u32>]) -> bool {
    let moved: Vec<usize> = (0..grids.len()).filter(|&index| grids[index].at != Some(places[index])).collect();
    let mut made = ComputeTaskPool::get()
        .scope(|scope| {
            for &index in &moved {
                let (center, half) = places[index];
                for first in (0..COMPOSE_CELLS).step_by(GRID_LAYERS_PER_TASK as usize) {
                    let layers = first..(first + GRID_LAYERS_PER_TASK).min(COMPOSE_CELLS);
                    scope.spawn(async move { grid_layers(objects, center, half, layers) });
                }
            }
        })
        .into_iter();
    let mut different = !moved.is_empty();
    for (index, grid) in grids.iter_mut().enumerate() {
        if moved.contains(&index) {
            grid.at = Some(places[index]);
            grid.cells = made.by_ref().take(COMPOSE_CELLS.div_ceil(GRID_LAYERS_PER_TASK) as usize).flatten().collect();
            grid.since.clear();
            grid.remember(objects.len());
            grid.flatten();
        } else if grid.follow(objects, changed) {
            grid.flatten();
            different = true;
        }
    }
    different
}

impl ObjectGrid {
    /// Writes down the cells of each object. A list for each of twenty thousand objects took
    /// longer than finding what is in them.
    fn remember(&mut self, objects: usize) {
        self.starts.clear();
        self.starts.resize(objects + 1, 0);
        for object in self.cells.iter().flatten() {
            self.starts[*object as usize + 1] += 1;
        }
        for object in 0..objects {
            self.starts[object + 1] += self.starts[object];
        }
        self.cells_of.clear();
        self.cells_of.resize(self.starts[objects] as usize, 0);
        let mut next = self.starts.clone();
        for (cell, list) in self.cells.iter().enumerate() {
            for object in list {
                let place = &mut next[*object as usize];
                self.cells_of[*place as usize] = cell as u16;
                *place += 1;
            }
        }
    }

    fn cells_at_first(&self, object: u32) -> &[u16] {
        let object = object as usize;
        match (self.starts.get(object), self.starts.get(object + 1)) {
            (Some(start), Some(end)) => &self.cells_of[*start as usize..*end as usize],
            _ => &[],
        }
    }

    fn follow(&mut self, objects: &[Option<CpuObject>], changed: &[Range<u32>]) -> bool {
        let Some((center, half)) = self.at else { return false };
        let room = GRID_MARGIN * 2.0 * half / COMPOSE_CELLS as f32;
        let mut different = false;
        for index in changed.iter().cloned().flatten() {
            let object = objects.get(index as usize).and_then(Option::as_ref);
            let known = self.since.get(&index);
            if let (Some(object), Some((Some(looked), _))) = (object, known)
                && object.moved_less_than(room, looked)
            {
                continue;
            }
            let mut now: Vec<u16> = Vec::new();
            if let Some(object) = object {
                cells_of(object, center, half, 0..COMPOSE_CELLS, |cell| now.push(cell as u16));
            }
            let before = known.map_or_else(|| self.cells_at_first(index), |(_, cells)| cells).to_vec();
            if before != now {
                different = true;
                for cell in before.iter().filter(|cell| !now.contains(cell)) {
                    let list = &mut self.cells[*cell as usize];
                    if let Ok(at) = list.binary_search(&index) {
                        list.remove(at);
                    }
                }
                for cell in &now {
                    let list = &mut self.cells[*cell as usize];
                    if let Err(at) = list.binary_search(&index) {
                        list.insert(at, index);
                    }
                }
            }
            self.since.insert(index, (object.map(CpuObject::looked), now));
        }
        different
    }

    fn flatten(&mut self) {
        self.ranges.clear();
        self.ranges.reserve(CELLS * 2);
        self.flat.clear();
        for list in &self.cells {
            self.ranges.extend([self.flat.len() as u32, list.len() as u32]);
            self.flat.extend_from_slice(list);
        }
        self.flat.push(0);
    }
}

/// The objects of each cell in some layers of a clipmap.
fn grid_layers(objects: &[Option<CpuObject>], center: Vec3, half: f32, layers: Range<u32>) -> Vec<Vec<u32>> {
    let first = (layers.start * COMPOSE_CELLS * COMPOSE_CELLS) as usize;
    let mut lists: Vec<Vec<u32>> = vec![Vec::new(); (COMPOSE_CELLS * COMPOSE_CELLS) as usize * layers.len()];
    for (index, object) in objects.iter().enumerate() {
        let Some(object) = object else { continue };
        cells_of(object, center, half, layers.clone(), |cell| lists[cell - first].push(index as u32));
    }
    lists
}

/// The cells that can see `object`, among those of some layers of a clipmap.
fn cells_of(object: &CpuObject, center: Vec3, half: f32, layers: Range<u32>, mut found: impl FnMut(usize)) {
    let voxel = 2.0 * half / GLOBAL_RESOLUTION as f32;
    // Smaller than a voxel: nothing of it would be seen in the field.
    if object.world_max.distance_squared(object.world_min) < voxel * voxel {
        return;
    }
    let band = 4.0 * voxel;
    let cell_size = 2.0 * half / COMPOSE_CELLS as f32;
    let corner = center - Vec3::splat(half);
    // A cell enters only if the surface of the object is close enough
    // to its centre (R05-05): large meshes cover many empty cells.
    let room = GRID_MARGIN * cell_size;
    let cell_reach = 0.5 * cell_size * 3f32.sqrt() + band + room;
    let lo = ((object.world_min - Vec3::splat(band + room) - corner) / cell_size).floor();
    let hi = ((object.world_max + Vec3::splat(band + room) - corner) / cell_size).floor();
    if hi.min_element() < 0.0 || lo.max_element() >= COMPOSE_CELLS as f32 {
        return;
    }
    let lo = lo.max(Vec3::ZERO).as_uvec3();
    let hi = hi.min(Vec3::splat(COMPOSE_CELLS as f32 - 1.0)).as_uvec3();
    let sdf = &object.sdf.chunks[object.chunk].sdf;
    let bounds = Aabb { min: sdf.volume_min, max: sdf.volume_max() };
    for z in lo.z.max(layers.start)..(hi.z + 1).min(layers.end) {
        for y in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let cell_center = corner + (Vec3::new(x as f32, y as f32, z as f32) + 0.5) * cell_size;
                let local = object.local_from_world.transform_point3(cell_center);
                let distance = sdf.sample(local.to_array());
                // `sample` is the band outside the volume and far from the
                // surface: the box is needed to avoid discarding by mistake.
                let near = if distance < sdf.band() * 0.999 {
                    distance * object.scale_min <= cell_reach
                } else {
                    // Outside the band: the surface is at least the band away (or the box).
                    bounds.distance_sq(local.to_array()).sqrt().max(sdf.band()) * object.scale_min <= cell_reach
                };
                if near {
                    found(((z * COMPOSE_CELLS + y) * COMPOSE_CELLS + x) as usize);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patina::core::atlas::AtlasRect;
    use crate::patina::core::mesh_sdf::{MeshSdf, MeshSdfSettings, bake};
    use crate::patina::sdf::ChunkData;
    use bevy::asset::AssetId;

    fn tetrahedron(size: f32) -> MeshSdf {
        let points = [[0.0, 0.0, 0.0], [size, 0.0, 0.0], [0.0, size, 0.0], [0.0, 0.0, size]];
        bake(&points, &[0, 2, 1, 0, 1, 3, 0, 3, 2, 1, 2, 3], &MeshSdfSettings::default()).unwrap()
    }

    fn asset(sdf: &MeshSdf) -> GpuAsset {
        GpuAsset {
            volume_min_voxel: [sdf.volume_min[0], sdf.volume_min[1], sdf.volume_min[2], sdf.voxel_size],
            bricks_offset: [sdf.bricks[0], sdf.bricks[1], sdf.bricks[2], 0],
            misc: [sdf.band(), 0.0, 0.0, 0.0],
        }
    }

    struct Scene {
        assets: Vec<GpuAsset>,
        meshes: Vec<Arc<MeshData>>,
    }

    impl Scene {
        /// Meshes of one, two and three pieces, a card for each.
        fn new() -> Self {
            let card = Card { center: [0.0; 3], extent: [1.0; 3], direction: 0 };
            let (mut assets, mut meshes) = (Vec::new(), Vec::new());
            for pieces in 1..4 {
                let chunks = (0..pieces).map(|piece| ChunkData { sdf: tetrahedron(1.0 + piece as f32), cards: vec![card] }).collect();
                let data = Arc::new(MeshData { chunks, level: 0 });
                assets.extend(data.chunks.iter().map(|chunk| asset(&chunk.sdf)));
                meshes.push(data);
            }
            Self { assets, meshes }
        }

        fn put(&self, lists: &mut SceneLists, place: usize, entity: u32, mesh: usize, at: Vec3, captured: bool) {
            let instance = SdfInstance {
                entity: Entity::from_raw_u32(entity).unwrap(),
                mesh: AssetId::default(),
                world_from_local: Mat4::from_translation(at),
            };
            let data = &self.meshes[mesh];
            let first = [0, 1, 3][mesh];
            let assets: Vec<u32> = (first..first + data.chunks.len() as u32).collect();
            let rect = AtlasRect { x: 8, y: 16, w: 16, h: 8 };
            let states: Vec<(Card, CardState)> = data
                .cards()
                .map(|card| (*card, CardState { rect: Some(rect), pending: None, captured, captured_at: 1 }))
                .collect();
            lists.set(place, Some((&instance, ListedMesh { data, assets: &assets }, Some(&states))), &self.assets);
        }
    }

    #[test]
    fn what_moves_is_written_where_it_was() {
        let (scene, mut lists) = (Scene::new(), SceneLists::default());
        scene.put(&mut lists, 0, 1, 1, Vec3::ZERO, false);
        scene.put(&mut lists, 1, 2, 2, Vec3::X * 9.0, true);
        assert_eq!((lists.objects.len(), lists.cards.len()), (5, 5));
        lists.take_changes();
        // Nothing is different: nothing to send.
        scene.put(&mut lists, 1, 2, 2, Vec3::X * 9.0, true);
        let changes = lists.take_changes();
        assert!(changes.objects.is_empty() && changes.cards.is_empty() && changes.boxes.is_empty());
        // It moves: its objects, not its cards.
        scene.put(&mut lists, 1, 2, 2, Vec3::X * 10.0, true);
        let changes = lists.take_changes();
        assert_eq!((changes.objects, changes.cards.len(), changes.boxes.len()), (vec![2..5], 0, 2));
        // A capture: its cards, not its objects.
        scene.put(&mut lists, 0, 1, 1, Vec3::ZERO, true);
        let changes = lists.take_changes();
        assert_eq!((changes.objects.len(), changes.cards), (0, vec![0..2]));
        let mut tiles = Vec::new();
        lists.tiles(&mut tiles);
        assert_eq!(tiles.len(), 10);
        // The card of an object names it, and the object its cards.
        for (index, object) in lists.objects.iter().enumerate() {
            assert_eq!(lists.cards[object.info[1] as usize].extent[3].to_bits(), index as u32);
        }
        // What goes away leaves its place to one like it.
        lists.set(0, None, &scene.assets);
        assert!(lists.spheres[0] == Vec4::ZERO && lists.place_of(Entity::from_raw_u32(1).unwrap()).is_none());
        scene.put(&mut lists, 0, 7, 1, Vec3::Y, true);
        assert_eq!((lists.objects.len(), lists.cards.len()), (5, 5));
        // Another mesh for the same entity.
        scene.put(&mut lists, 0, 7, 0, Vec3::Y, true);
        assert_eq!(lists.objects.len(), 6);
        assert_eq!(lists.spheres.iter().filter(|sphere| sphere.w > 0.0).count(), 4);
    }

    #[test]
    fn grids_that_follow_are_those_made_again() {
        ComputeTaskPool::get_or_init(Default::default);
        let (scene, mut lists) = (Scene::new(), SceneLists::default());
        let at = |i: usize, step: usize| {
            let moved = if i % 7 == 0 { step as f32 * 3.1 } else { 0.0 };
            Vec3::new(i as f32 * 2.3 - 40.0 + moved, (i * 7 % 13) as f32, i as f32 - 20.0)
        };
        let mut places = [(Vec3::ZERO, 25.0), (Vec3::new(6.0, 0.0, 3.0), 50.0)];
        let mut grids = vec![ObjectGrid::default(); 2];
        for step in 0..6 {
            for i in 0..40 {
                // Some go away and come back.
                if i % 11 == step {
                    lists.set(i, None, &scene.assets);
                } else {
                    scene.put(&mut lists, i, i as u32 + 1, i % 3, at(i, step), true);
                }
            }
            if step == 4 {
                places[0].0.x += 6.25;
            }
            let changes = lists.take_changes();
            assert!(update_grids(&mut grids, lists.objects_seen(), &places, &changes.objects));
            // One more, a few centimetres: nobody looks for its cells.
            scene.put(&mut lists, 39, 40, 0, at(39, step) + Vec3::X * 0.05, true);
            let changes = lists.take_changes();
            assert!(!update_grids(&mut grids, lists.objects_seen(), &places, &changes.objects));
            scene.put(&mut lists, 39, 40, 0, at(39, step), true);
            lists.take_changes();
            let mut again = vec![ObjectGrid::default(); 2];
            update_grids(&mut again, lists.objects_seen(), &places, &[]);
            for (grid, again) in grids.iter().zip(&again) {
                assert!(grid.cells == again.cells && grid.ranges == again.ranges && grid.flat == again.flat, "step {step}");
                assert!(grid.flat.len() > 1);
            }
        }
        assert!(!update_grids(&mut grids, lists.objects_seen(), &places, &[]), "nothing moved");
    }

    #[test]
    fn close_ranges_are_one_copy() {
        assert_eq!(joined(vec![40..50, 0..2, 5..5, 3..6, 90..91], 4), [0..6, 40..50, 90..91]);
    }

    #[test]
    fn a_stretch_that_is_left_is_used_again() {
        let mut room = Room::default();
        assert_eq!([room.take(3), room.take(2), room.take(3)], [0, 3, 5]);
        room.leave(0, 3);
        assert_eq!([room.take(2), room.take(3), room.length], [8, 0, 10]);
    }
}
