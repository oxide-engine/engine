//! The objects and the cards of the scene as the shaders read them, each one always in the same
//! place: when something moves, only its part is written again and sent to the graphics card.

use std::hash::BuildHasher;
use std::ops::Range;
use std::sync::Arc;

use bevy::ecs::entity::EntityHashMap;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::platform::hash::FixedHasher;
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
    /// x: asset; y: first card; z: cards; w: 1 for the crown of a tree (`MeshData::foliage`).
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

impl CpuObject {
    /// How far in the world the box of the mesh is from a point of its space: as in
    /// `object_distance`, along the axes of the world.
    fn box_distance(&self, local: Vec3) -> f32 {
        let sdf = &self.sdf.chunks[self.chunk].sdf;
        let (min, max) = (Vec3::from(sdf.volume_min) + sdf.band(), Vec3::from(sdf.surface_max));
        self.world_from_local.transform_vector3(local - local.clamp(min, max)).length()
    }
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
    mesh: AssetId<Mesh>,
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

pub(super) struct SceneLists {
    places: Vec<Option<Listed>>,
    place_of: EntityHashMap<u32>,
    pub objects: Vec<GpuObject>,
    /// Centre and radius of each object; radius 0 where there is none.
    pub spheres: Vec<Vec4>,
    cpu: Vec<Option<CpuObject>>,
    pub cards: Vec<GpuCard>,
    /// Whose each card is, whatever its number ([`card_owner`]); 0 where there is none.
    owners: Vec<u32>,
    object_room: Room,
    card_room: Room,
    /// What changed since [`Self::take_changes`].
    changes: Changes,
}

/// What is to be sent to the graphics card, and what the global field has to follow.
#[derive(Default)]
pub(super) struct Changes {
    /// The lists are new ones: what was made from those before names other objects and other
    /// cards, or some that are no more, also where nothing else changed.
    pub again: bool,
    pub objects: Vec<Range<u32>>,
    pub cards: Vec<Range<u32>>,
    /// The boxes that something left or entered.
    pub boxes: Vec<(Vec3, Vec3)>,
}

/// Lists with nothing in them. They say so at once: with a scene that went away there is no
/// other change to learn it from.
impl Default for SceneLists {
    fn default() -> Self {
        Self {
            places: Vec::new(),
            place_of: EntityHashMap::default(),
            objects: Vec::new(),
            spheres: Vec::new(),
            cpu: Vec::new(),
            cards: Vec::new(),
            owners: Vec::new(),
            object_room: Room::default(),
            card_room: Room::default(),
            changes: Changes { again: true, ..default() },
        }
    }
}

/// Names a card of an entity for as long as the entity is there: its number is another one when
/// the lists are made again, and goes to somebody else when the entity leaves. Never zero.
fn card_owner(entity: Entity, card: u32) -> u32 {
    FixedHasher.hash_one((entity, card)) as u32 | 1
}

impl SceneLists {
    pub fn place_of(&self, entity: Entity) -> Option<usize> {
        self.place_of.get(&entity).map(|place| *place as usize)
    }

    /// The places written with one of these meshes, whatever is in them now.
    pub fn places_with(&self, meshes: &HashSet<AssetId<Mesh>>) -> impl Iterator<Item = usize> {
        let has = |listed: &Option<Listed>| listed.as_ref().is_some_and(|listed| meshes.contains(&listed.mesh));
        self.places.iter().enumerate().filter(move |(_, listed)| has(listed)).map(|(place, _)| place)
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
                // A mesh that left the atlas and is back has other assets there.
                let same_assets = listed.objects.clone().zip(mesh.assets).all(|(object, asset)| self.objects[object as usize].info[0] == *asset);
                let still = listed.world_from_local == instance.world_from_local && Arc::ptr_eq(&listed.data, mesh.data) && same_assets;
                (listed.objects, listed.cards, Some((listed.min, listed.max, still)))
            }
            None => {
                let first = self.object_room.take(object_count);
                let first_card = self.card_room.take(card_count);
                self.objects.resize(self.object_room.length as usize, GpuObject::zeroed());
                self.spheres.resize(self.object_room.length as usize, Vec4::ZERO);
                self.cpu.resize(self.object_room.length as usize, None);
                self.cards.resize(self.card_room.length as usize, GpuCard::zeroed());
                self.owners.resize(self.card_room.length as usize, 0);
                for card in 0..card_count {
                    self.owners[(first_card + card) as usize] = card_owner(instance.entity, card);
                }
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
                    info: [asset_index, first_card, card_count, mesh.data.foliage as u32],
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
            mesh: instance.mesh,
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
            self.owners[card as usize] = 0;
        }
        self.object_room.leave(listed.objects.start, listed.objects.len() as u32);
        self.card_room.leave(listed.cards.start, listed.cards.len() as u32);
        self.changes.objects.push(listed.objects);
        self.changes.cards.push(listed.cards);
        self.changes.boxes.push((listed.min, listed.max));
    }

    /// The 8×8 tiles of the captured cards: 24 bits of card index, 4+4 of tile.
    fn tiles(&self, out: &mut Vec<u32>) {
        out.clear();
        for (index, card) in self.cards.iter().enumerate() {
            for ty in 0..card.atlas[3] / 8 {
                for tx in 0..card.atlas[2] / 8 {
                    out.push(((index as u32) << 8) | (ty << 4) | tx);
                }
            }
        }
    }

    /// Where a tile of [`Self::tiles`] is in the atlas, in tiles from its corner.
    pub fn atlas_tile(&self, tile: u32) -> [u32; 2] {
        let [x, y, ..] = self.cards[(tile >> 8) as usize].atlas;
        [x / 8 + (tile & 15), y / 8 + ((tile >> 4) & 15)]
    }

    /// Whose card a tile of [`Self::tiles`] is of ([`card_owner`]).
    pub fn tile_owner(&self, tile: u32) -> u32 {
        self.owners[(tile >> 8) as usize]
    }

    /// The objects as the grids of the global field see them.
    pub fn objects_seen(&self) -> &[Option<CpuObject>] {
        &self.cpu
    }
}

/// The tiles to light: they name cards by number, and so are only good for the lists they were
/// made from.
#[derive(Default)]
pub(super) struct CardTiles {
    pub list: Vec<u32>,
    /// Changes when the list is made.
    pub revision: u64,
}

impl CardTiles {
    /// To call with all that changes in `lists`, before anybody looks at a tile.
    pub fn follow(&mut self, lists: &SceneLists, changes: &Changes) {
        if changes.again || !changes.cards.is_empty() {
            lists.tiles(&mut self.list);
            self.revision += 1;
        }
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

/// Objects whose cells one task looks for.
const OBJECTS_PER_TASK: usize = 256;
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
/// moved, came or went: whether something is different in one of them.
///
/// A grid that moves goes by whole cells, and those that it still covers are what they were: the
/// others are filled by all the threads. In a city of fourteen thousand objects a grid made anew
/// took a hundred milliseconds, at every few steps.
pub(super) fn update_grids(grids: &mut [ObjectGrid], objects: &[Option<CpuObject>], places: &[(Vec3, f32)], changed: &[Range<u32>]) -> bool {
    let mut work: Vec<Work> = grids.iter().zip(places).map(|(grid, place)| grid.work(*place, objects, changed)).collect();
    let cells_at = |object: u32, place: (Vec3, f32)| {
        let mut cells: Vec<u16> = Vec::new();
        if let Some(object) = objects.get(object as usize).and_then(Option::as_ref) {
            cells_of(object, place, None, |cell| cells.push(cell));
        }
        cells
    };
    // The few that move in every frame are not worth waking up anybody.
    if work.iter().all(|work| work.moves.is_none() && work.follow.len() < OBJECTS_PER_TASK / 4) {
        let mut different = false;
        for ((grid, mut work), place) in grids.iter_mut().zip(work).zip(places) {
            work.cells = work.follow.iter().map(|object| cells_at(*object, *place)).collect();
            different |= grid.update(objects, *place, work);
        }
        return different;
    }
    enum Found {
        /// The cells of the objects that changed.
        Changed(Vec<Vec<u16>>),
        /// What is in the cells that are new.
        New(Vec<(u16, u32)>),
    }
    let pool = ComputeTaskPool::get();
    let cells_at = &cells_at;
    let found = pool.scope(|scope| {
        for (index, work) in work.iter().enumerate() {
            if let Some(at) = grids[index].at {
                for some in work.follow.chunks(OBJECTS_PER_TASK) {
                    scope.spawn(async move { (index, Found::Changed(some.iter().map(|object| cells_at(*object, at)).collect())) });
                }
            }
            if let Some(shift) = work.moves {
                let place = places[index];
                for (task, objects) in objects.chunks(OBJECTS_PER_TASK).enumerate() {
                    let first = (task * OBJECTS_PER_TASK) as u32;
                    scope.spawn(async move { (index, Found::New(new_cells(objects, first, place, shift))) });
                }
            }
        }
    });
    // In the order of the tasks, so the objects of a cell are in order too.
    for (index, found) in found {
        match found {
            Found::Changed(cells) => work[index].cells.extend(cells),
            Found::New(cells) => work[index].new.push(cells),
        }
    }
    let different = pool.scope(|scope| {
        for ((grid, work), place) in grids.iter_mut().zip(work).zip(places) {
            scope.spawn(async move { grid.update(objects, *place, work) });
        }
    });
    different.contains(&true)
}

/// What a grid has to do.
struct Work {
    /// It goes elsewhere: by how many cells, or `None` when nothing of it stays.
    moves: Option<Option<IVec3>>,
    /// The objects whose cells can be others, and which they are now.
    follow: Vec<u32>,
    cells: Vec<Vec<u16>>,
    /// The cells that were not there before it moved, with the objects they see.
    new: Vec<Vec<(u16, u32)>>,
}

/// Whether a cell was already in a grid that moved by `shift` cells (`None`: nothing of it stays).
fn was_there(cell: UVec3, shift: Option<IVec3>) -> bool {
    shift.is_some_and(|shift| {
        let before = cell.as_ivec3() + shift;
        before.min_element() >= 0 && before.max_element() < COMPOSE_CELLS as i32
    })
}

fn index_of(cell: UVec3) -> usize {
    ((cell.z * COMPOSE_CELLS + cell.y) * COMPOSE_CELLS + cell.x) as usize
}

impl ObjectGrid {
    /// By how many cells it moves to get there; `None` when no cell of now is in it any more.
    fn shift_to(&self, (center, half): (Vec3, f32)) -> Option<IVec3> {
        let (from, before) = self.at.filter(|(_, before)| *before == half)?;
        let cells = (center - from) / (2.0 * before / COMPOSE_CELLS as f32);
        let whole = cells.round();
        let is_whole = cells.abs_diff_eq(whole, 1e-2) && whole.abs().max_element() < COMPOSE_CELLS as f32;
        is_whole.then(|| whole.as_ivec3())
    }

    /// The cells that it still covers go where they are now, the others are empty.
    fn move_to(&mut self, place: (Vec3, f32), shift: Option<IVec3>) {
        let mut before = std::mem::replace(&mut self.cells, vec![Vec::new(); CELLS]);
        if let Some(shift) = shift {
            for z in 0..COMPOSE_CELLS {
                for y in 0..COMPOSE_CELLS {
                    for cell in (0..COMPOSE_CELLS).map(|x| UVec3::new(x, y, z)).filter(|cell| was_there(*cell, Some(shift))) {
                        self.cells[index_of(cell)] = std::mem::take(&mut before[index_of((cell.as_ivec3() + shift).as_uvec3())]);
                    }
                }
            }
        }
        self.at = Some(place);
        self.since.clear();
    }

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

    fn work(&self, place: (Vec3, f32), objects: &[Option<CpuObject>], changed: &[Range<u32>]) -> Work {
        let mut work = Work { moves: None, follow: Vec::new(), cells: Vec::new(), new: Vec::new() };
        work.moves = (self.at != Some(place)).then(|| self.shift_to(place));
        // What goes away whole does not follow anybody.
        if let Some((_, half)) = self.at.filter(|_| work.moves != Some(None)) {
            let room = GRID_MARGIN * 2.0 * half / COMPOSE_CELLS as f32;
            let can_be_elsewhere = |index: &u32| match (objects.get(*index as usize).and_then(Option::as_ref), self.since.get(index)) {
                (Some(object), Some((Some(looked), _))) => !object.moved_less_than(room, looked),
                (None, Some((None, _))) => false,
                (None, None) => !self.cells_at_first(*index).is_empty(),
                _ => true,
            };
            work.follow = changed.iter().cloned().flatten().filter(can_be_elsewhere).collect();
        }
        work
    }

    /// Whether something is different in it.
    fn update(&mut self, objects: &[Option<CpuObject>], place: (Vec3, f32), work: Work) -> bool {
        let mut different = work.moves.is_some();
        for (index, now) in work.follow.into_iter().zip(work.cells) {
            // Both are in order.
            let before = self.since.get(&index).map_or_else(|| self.cells_at_first(index), |(_, cells)| cells).to_vec();
            different |= before != now;
            for cell in before.iter().filter(|cell| now.binary_search(cell).is_err()) {
                let list = &mut self.cells[*cell as usize];
                if let Ok(at) = list.binary_search(&index) {
                    list.remove(at);
                }
            }
            for cell in now.iter().filter(|cell| before.binary_search(cell).is_err()) {
                let list = &mut self.cells[*cell as usize];
                if let Err(at) = list.binary_search(&index) {
                    list.insert(at, index);
                }
            }
            let looked = objects.get(index as usize).and_then(Option::as_ref).map(CpuObject::looked);
            self.since.insert(index, (looked, now));
        }
        if let Some(shift) = work.moves {
            self.move_to(place, shift);
            for (cell, object) in work.new.into_iter().flatten() {
                self.cells[cell as usize].push(object);
            }
            self.remember(objects.len());
        }
        if different {
            self.flatten();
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

/// The cells that can see some objects, of those that were not in the grid before it moved: each
/// with the number of the object, which for the first of them is `first`.
fn new_cells(objects: &[Option<CpuObject>], first: u32, place: (Vec3, f32), shift: Option<IVec3>) -> Vec<(u16, u32)> {
    let mut found = Vec::new();
    for (object, number) in objects.iter().zip(first..) {
        if let Some(object) = object {
            cells_of(object, place, shift, |cell| found.push((cell, number)));
        }
    }
    found
}

/// The cells of a clipmap that can see `object`, without those it had before it moved by `shift`.
fn cells_of(object: &CpuObject, (center, half): (Vec3, f32), shift: Option<IVec3>, mut found: impl FnMut(u16)) {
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
    for z in lo.z..=hi.z {
        for y in lo.y..=hi.y {
            for cell in (lo.x..=hi.x).map(|x| UVec3::new(x, y, z)).filter(|cell| !was_there(*cell, shift)) {
                let cell_center = corner + (cell.as_vec3() + 0.5) * cell_size;
                let local = object.local_from_world.transform_point3(cell_center);
                // `sample` is the band outside the volume and far from the surface.
                let distance = (sdf.sample(local.to_array()) * object.scale_min).max(object.box_distance(local));
                if distance <= cell_reach {
                    found(index_of(cell) as u16);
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
            misc: [sdf.band(), sdf.surface_max[0], sdf.surface_max[1], sdf.surface_max[2]],
        }
    }

    struct Scene {
        assets: Vec<GpuAsset>,
        meshes: Vec<Arc<MeshData>>,
        /// The asset that the first piece has.
        first: u32,
    }

    impl Scene {
        /// Meshes of one, two and three pieces, a card for each.
        fn new() -> Self {
            let card = Card { center: [0.0; 3], extent: [1.0; 3], direction: 0 };
            let (mut assets, mut meshes) = (Vec::new(), Vec::new());
            for pieces in 1..4 {
                let chunks = (0..pieces).map(|piece| ChunkData { sdf: tetrahedron(1.0 + piece as f32), cards: vec![card] }).collect();
                let data = Arc::new(MeshData { chunks, level: 0, foliage: false });
                assets.extend(data.chunks.iter().map(|chunk| asset(&chunk.sdf)));
                meshes.push(data);
            }
            Self { assets, meshes, first: 0 }
        }

        fn put(&self, lists: &mut SceneLists, place: usize, entity: u32, mesh: usize, at: Vec3, captured: bool) {
            let instance = SdfInstance {
                entity: Entity::from_raw_u32(entity).unwrap(),
                mesh: AssetId::default(),
                world_from_local: Mat4::from_translation(at),
            };
            let data = &self.meshes[mesh];
            let first = self.first + [0, 1, 3][mesh];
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

    /// Every tile names a card that is there, and that was captured.
    fn can_be_lit(tiles: &CardTiles, lists: &SceneLists) -> bool {
        tiles.list.iter().all(|tile| {
            let card = &lists.cards[(tile >> 8) as usize];
            card.atlas[3] > 0 && lists.tile_owner(*tile) != 0 && lists.atlas_tile(*tile)[0] >= card.atlas[0] / 8
        })
    }

    /// #231: the lists of a level that goes away are made again, with nothing in them: no card
    /// changes, and the tiles to light were those of the level.
    #[test]
    fn a_scene_that_goes_away_at_once_leaves_no_tile_to_light() {
        let (scene, mut lists, mut tiles) = (Scene::new(), SceneLists::default(), CardTiles::default());
        const ALL: usize = 3000;
        for place in 0..ALL {
            scene.put(&mut lists, place, place as u32 + 1, 1, Vec3::X * place as f32, true);
        }
        let changes = lists.take_changes();
        tiles.follow(&lists, &changes);
        assert_eq!(tiles.list.len(), ALL * 2 * 2);
        for place in 0..ALL {
            lists.set(place, None, &scene.assets);
        }
        lists.take_changes();
        assert!(lists.is_wasteful());
        let mut lists = SceneLists::default();
        let changes = lists.take_changes();
        assert!(changes.again && changes.cards.is_empty() && changes.objects.is_empty());
        let revision = tiles.revision;
        tiles.follow(&lists, &changes);
        assert!(tiles.list.is_empty() && tiles.revision > revision && can_be_lit(&tiles, &lists));
        // Once: from there on only what changes.
        assert!(!lists.take_changes().again);
        // The next level.
        scene.put(&mut lists, 0, 9000, 0, Vec3::ZERO, true);
        let changes = lists.take_changes();
        tiles.follow(&lists, &changes);
        assert!(tiles.list.len() == 2 && can_be_lit(&tiles, &lists));
    }

    /// What stays has other numbers then, and is known all the same: its light is kept.
    #[test]
    fn a_scene_that_shrinks_keeps_the_light_of_what_stays() {
        let (scene, mut lists, mut tiles) = (Scene::new(), SceneLists::default(), CardTiles::default());
        const ALL: usize = 3000;
        for place in 0..ALL {
            scene.put(&mut lists, place, place as u32 + 1, 1, Vec3::X * place as f32, place % 1000 == 500);
        }
        let changes = lists.take_changes();
        tiles.follow(&lists, &changes);
        let owners = |tiles: &CardTiles, lists: &SceneLists| tiles.list.iter().map(|tile| lists.tile_owner(*tile)).collect::<Vec<_>>();
        let (before, numbers) = (owners(&tiles, &lists), tiles.list.clone());
        assert_eq!(before.len(), 3 * 2 * 2);
        for place in (0..ALL).filter(|place| place % 1000 != 500) {
            lists.set(place, None, &scene.assets);
        }
        let changes = lists.take_changes();
        tiles.follow(&lists, &changes);
        assert!(owners(&tiles, &lists) == before && can_be_lit(&tiles, &lists) && lists.is_wasteful());
        let mut lists = SceneLists::default();
        for place in [500, 1500, 2500] {
            scene.put(&mut lists, place, place as u32 + 1, 1, Vec3::X * place as f32, true);
        }
        let changes = lists.take_changes();
        tiles.follow(&lists, &changes);
        assert!(can_be_lit(&tiles, &lists) && tiles.list != numbers);
        assert_eq!(owners(&tiles, &lists), before);
        // Somebody else in the same stretch is not them.
        lists.set(500, None, &scene.assets);
        scene.put(&mut lists, 500, 7000, 1, Vec3::ZERO, true);
        let changes = lists.take_changes();
        tiles.follow(&lists, &changes);
        assert_eq!(owners(&tiles, &lists).iter().zip(&before).filter(|(now, before)| now == before).count(), 2 * 2 * 2);
    }

    #[test]
    fn a_mesh_that_is_back_in_the_atlas_has_other_assets_there() {
        let (mut scene, mut lists) = (Scene::new(), SceneLists::default());
        scene.put(&mut lists, 1, 1, 1, Vec3::ZERO, true);
        assert_eq!(lists.places_with(&HashSet::from_iter([AssetId::default()])).collect::<Vec<_>>(), [1]);
        assert_eq!(lists.places_with(&HashSet::default()).count(), 0);
        lists.take_changes();
        scene.assets.extend_from_within(..);
        scene.first = 6;
        scene.put(&mut lists, 1, 1, 1, Vec3::ZERO, true);
        assert_eq!(lists.objects.iter().map(|object| object.info[0]).collect::<Vec<_>>(), [7, 8]);
        assert_eq!(lists.take_changes().objects, vec![0..2]);
    }

    /// #245: a cube made into a roof was near the whole level.
    #[test]
    fn a_stretched_object_is_as_far_as_it_looks() {
        let corners: Vec<[f32; 3]> = (0..8).map(|i| std::array::from_fn(|axis| if i >> axis & 1 == 1 { 0.5 } else { -0.5 })).collect();
        let sides = [0, 2, 1, 1, 2, 3, 4, 5, 6, 5, 7, 6, 0, 1, 4, 1, 5, 4, 2, 6, 3, 3, 6, 7, 0, 4, 2, 2, 4, 6, 1, 3, 5, 3, 7, 5];
        let sdf = bake(&corners, &sides, &MeshSdfSettings::default()).unwrap();
        let data = Arc::new(MeshData { chunks: vec![ChunkData { sdf, cards: Vec::new() }], level: 0, foliage: false });
        let size = Vec3::new(14.0, 14.0, 0.3);
        let place = Mat4::from_scale_rotation_translation(size, Quat::from_rotation_z(0.6), Vec3::new(3.0, -2.0, 4.2));
        let roof = CpuObject { world_min: Vec3::ZERO, world_max: Vec3::ZERO, local_from_world: place.inverse(), world_from_local: place, scale_min: 0.3, sdf: data, chunk: 0 };
        for point in [Vec3::new(30.0, 4.0, 1.0), Vec3::new(3.0, -2.0, 0.0), Vec3::new(-9.0, -9.0, 4.2), Vec3::new(11.5, -2.0, 4.0), Vec3::new(3.0, -2.0, 4.2)] {
            let turned = Quat::from_rotation_z(-0.6) * (point - Vec3::new(3.0, -2.0, 4.2));
            let truth = (turned.abs() - size / 2.0).max(Vec3::ZERO).length();
            let found = roof.box_distance(roof.local_from_world.transform_point3(point));
            assert!((found - truth).abs() < 1e-3, "{point}: {found} of {truth}");
        }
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
            // They go by whole cells, together with what is in them, and once far away.
            match step {
                2 => places[1].0 += Vec3::new(-6.25, 12.5, 6.25),
                4 => places[0].0.x += 6.25,
                5 => places[1].0.x -= 300.0,
                _ => {}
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
                assert_eq!(grid.flat.len() > 1, grid.at.unwrap().0.x > -100.0, "step {step}");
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
