//! Instances that stand still.
//!
//! An instance that moves is written at every frame, with the inverse of its matrix, once for
//! each view. For the twenty thousand objects of a town that took longer than drawing them.
//! Those that do not move are written once, in the part of the buffer that stays (`bulk.rs`),
//! in pages of 64 that stand near one another: a page out of sight is left out by the CPU with
//! all that is in it.
//!
//! Which ones they are is worked out by `extract_instances`, that looks only at what changed.

use std::collections::{BTreeSet, HashMap};

use bevy::ecs::entity::EntityHashMap;
use bevy::math::{Affine3A, Mat4};
use bevy::prelude::*;

use super::asset::FacetAsset;
use super::bulk::{RangeAllocator, motion_flags};
use super::material::{ExtractedMaterials, InstanceMaterial, Motion};
use super::render::{FacetGpuMeshes, GpuInstance, NO_MESH};

/// Instances in a page: as many as a workgroup of `cull_instances` examines.
pub(crate) const PAGE: u32 = 64;

/// Side of the smallest cubes whose instances share a page, in metres.
const SMALLEST: f32 = 4.0;
/// The largest ones are twice as large this many times: 1 km.
const LARGEST: u8 = 8;

/// A cube of the world: how many times it is twice the smallest ones, and which one it is.
type Place = (u8, IVec3);

fn place_of(at: Vec3, size: u8) -> Place {
    (size, (at / (SMALLEST * f32::from(1u16 << size))).floor().as_ivec3())
}

/// The one twice as large it is in.
fn around((size, at): Place) -> Option<Place> {
    (size < LARGEST).then(|| (size + 1, at.div_euclid(IVec3::splat(2))))
}

/// Where the instances of a cube are. A page is of the largest cube that it is enough for:
/// where there is little it holds what is in a kilometre, in a street what is in a few metres.
enum Room {
    /// Several only in the smallest cubes.
    Pages(Vec<usize>),
    /// In the cubes it is made of. How many of them have something.
    Parts(u32),
}

/// What is written of an instance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Still {
    pub entity: Entity,
    pub asset: AssetId<FacetAsset>,
    pub mesh: u32,
    pub world_from_local: Affine3A,
    pub material: InstanceMaterial,
}

struct Page {
    place: Place,
    /// Its first instance in the buffer.
    first: u32,
    rows: Vec<Option<Still>>,
    count: u32,
    bounds: Option<(Vec3, Vec3)>,
}

#[derive(Default)]
pub(crate) struct Settled {
    pages: Vec<Option<Page>>,
    /// Places of `pages` with nothing in them.
    holes: Vec<usize>,
    places: HashMap<Place, Room>,
    /// The page and the row of each instance.
    at: EntityHashMap<(usize, usize)>,
    /// Pages to write again.
    changed: BTreeSet<usize>,
    /// How many instances use each material, and how it moved them when they were written.
    materials: HashMap<InstanceMaterial, (u32, Option<Motion>)>,
    /// Those nobody used before.
    pub(crate) new_materials: Vec<InstanceMaterial>,
    /// The page to look at again next ([`Self::look_over`]).
    watch: usize,
}

impl Settled {
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.at.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.at.is_empty()
    }

    pub(crate) fn get(&self, entity: Entity) -> Option<&Still> {
        let &(page, row) = self.at.get(&entity)?;
        self.pages[page].as_ref()?.rows[row].as_ref()
    }

    /// Where an instance is in the buffer.
    pub(crate) fn index_of(&self, entity: Entity) -> Option<u32> {
        let &(page, row) = self.at.get(&entity)?;
        Some(self.pages[page].as_ref()?.first + row as u32)
    }

    pub(crate) fn uses(&self, material: &InstanceMaterial) -> bool {
        self.materials.contains_key(material)
    }

    /// A material goes on moving some of them.
    pub(crate) fn sways(&self) -> bool {
        self.materials.values().any(|(_, motion)| motion.is_some_and(|motion| motion.by_itself))
    }

    /// Puts an instance in the page of the place it stands in. `end`: the length of the part
    /// that stays, which grows for a new page. False: there is no room before `limit`.
    pub(crate) fn settle(&mut self, still: Still, free: &mut RangeAllocator, end: &mut u32, limit: u32) -> bool {
        let at = Vec3::from(still.world_from_local.translation);
        if let Some(&(page, row)) = self.at.get(&still.entity) {
            let there = self.pages[page].as_mut().expect("a page with instances");
            if there.place == place_of(at, there.place.0) {
                let old = there.rows[row].replace(still).expect("the row of an instance");
                if old != still {
                    self.changed.insert(page);
                    self.count_material(still.material, 1);
                    self.count_material(old.material, -1);
                }
                return true;
            }
            self.lift(still.entity, free);
        }
        let Some(page) = self.page_for(at, free, end, limit) else { return false };
        self.put(still, page);
        self.count_material(still.material, 1);
        true
    }

    fn put(&mut self, still: Still, page: usize) {
        let there = self.pages[page].as_mut().expect("a page");
        let row = there.rows.iter().position(Option::is_none).expect("a page with room");
        there.rows[row] = Some(still);
        there.count += 1;
        self.at.insert(still.entity, (page, row));
        self.changed.insert(page);
    }

    /// The page with room of the place around a point.
    fn page_for(&mut self, at: Vec3, free: &mut RangeAllocator, end: &mut u32, limit: u32) -> Option<usize> {
        let mut size = LARGEST;
        loop {
            let place = place_of(at, size);
            match self.places.get(&place) {
                Some(Room::Parts(_)) => size -= 1,
                Some(Room::Pages(pages)) => {
                    let has_room = |page: &&usize| self.pages[**page].as_ref().is_some_and(|page| page.count < PAGE);
                    if let Some(page) = pages.iter().rev().find(has_room) {
                        return Some(*page);
                    }
                    if size == 0 {
                        return self.new_page(place, free, end, limit);
                    }
                    // Too much for a page: it goes in those of the eight parts of the place.
                    if end.saturating_add(8 * PAGE) > limit {
                        return None;
                    }
                    let full = pages.first().copied()?;
                    let page = self.pages[full].take()?;
                    self.holes.push(full);
                    self.changed.remove(&full);
                    self.places.insert(place, Room::Parts(0));
                    free.free(page.first..page.first + PAGE);
                    free.emptied.push(page.first..page.first + PAGE);
                    for still in page.rows.into_iter().flatten() {
                        let part = place_of(still.world_from_local.translation.into(), size - 1);
                        let page = match self.places.get(&part) {
                            Some(Room::Pages(pages)) => pages[0],
                            _ => self.new_page(part, free, end, limit)?,
                        };
                        self.put(still, page);
                    }
                }
                None => return self.new_page(place, free, end, limit),
            }
        }
    }

    fn new_page(&mut self, place: Place, free: &mut RangeAllocator, end: &mut u32, limit: u32) -> Option<usize> {
        let range = free.allocate(PAGE, *end);
        if range.end > limit {
            // What is past the end was nobody's.
            if range.start < *end {
                free.free(range.start..range.end.min(*end));
            }
            return None;
        }
        *end = range.end.max(*end);
        let page = self.holes.pop().unwrap_or_else(|| {
            self.pages.push(None);
            self.pages.len() - 1
        });
        self.pages[page] = Some(Page { place, first: range.start, rows: vec![None; PAGE as usize], count: 0, bounds: None });
        match self.places.entry(place).or_insert_with(|| Room::Pages(Vec::new())) {
            Room::Pages(pages) => {
                pages.push(page);
                if pages.len() == 1
                    && let Some(Room::Parts(parts)) = around(place).and_then(|around| self.places.get_mut(&around))
                {
                    *parts += 1;
                }
            }
            Room::Parts(_) => unreachable!("a place in parts has no pages"),
        }
        Some(page)
    }

    /// A page has nothing left in it.
    fn give_back(&mut self, page: usize, free: &mut RangeAllocator) {
        let Some(empty) = self.pages[page].take() else { return };
        self.holes.push(page);
        self.changed.remove(&page);
        // Whoever is written there next comes after it has been written empty.
        free.free(empty.first..empty.first + PAGE);
        free.emptied.push(empty.first..empty.first + PAGE);
        if let Some(Room::Pages(pages)) = self.places.get_mut(&empty.place) {
            pages.retain(|other| *other != page);
            if !pages.is_empty() {
                return;
            }
        }
        let mut gone = Some(empty.place);
        while let Some(place) = gone {
            self.places.remove(&place);
            gone = around(place).filter(|around| match self.places.get_mut(around) {
                Some(Room::Parts(parts)) => {
                    *parts -= 1;
                    *parts == 0
                }
                _ => false,
            });
        }
    }

    /// Takes an instance out: it is gone, or it moves. Returns it as it was.
    pub(crate) fn lift(&mut self, entity: Entity, free: &mut RangeAllocator) -> Option<Still> {
        let (page, row) = self.at.remove(&entity)?;
        let there = self.pages[page].as_mut()?;
        let old = there.rows[row].take();
        there.count -= 1;
        if there.count == 0 {
            self.give_back(page, free);
        } else {
            self.changed.insert(page);
        }
        if let Some(old) = &old {
            self.count_material(old.material, -1);
        }
        old
    }

    fn count_material(&mut self, material: InstanceMaterial, by: i32) {
        // Not written yet: however it moves them, it is not in another way.
        let (count, _) = self.materials.entry(material).or_insert((0, None));
        if *count == 0 {
            self.new_materials.push(material);
        }
        *count = count.saturating_add_signed(by);
        if *count == 0 {
            self.materials.remove(&material);
        }
    }

    /// The instances of one page, another at every call: who draws them checks that they are
    /// still in the game, whatever it was told or not.
    pub(crate) fn look_over(&mut self) -> Vec<Entity> {
        if self.pages.is_empty() {
            return Vec::new();
        }
        self.watch = (self.watch + 1) % self.pages.len();
        self.pages[self.watch].iter().flat_map(|page| page.rows.iter().flatten().map(|still| still.entity)).collect()
    }

    /// All of them are written again: the meshes have other numbers.
    pub(crate) fn renumber(&mut self) {
        self.changed.extend(self.pages.iter().enumerate().filter(|(_, page)| page.is_some()).map(|(index, _)| index));
    }

    /// The materials that move their vertices in another way than when their instances were
    /// written.
    pub(crate) fn follow_motions(&mut self, extracted: &ExtractedMaterials) {
        let mut any = false;
        for (material, (_, motion)) in &mut self.materials {
            let now = extracted.motion(material);
            any |= motion.replace(now).is_some_and(|was| was != now);
        }
        if any {
            self.renumber();
        }
    }

    /// Writes the pages that changed in `mirror`, and in `dirty` where they are.
    pub(crate) fn write(
        &mut self,
        mirror: &mut [GpuInstance],
        dirty: &mut Vec<std::ops::Range<u32>>,
        gpu: &FacetGpuMeshes,
        extracted: &ExtractedMaterials,
        mut slot: impl FnMut(InstanceMaterial) -> u32,
    ) {
        for page in std::mem::take(&mut self.changed) {
            let Some(page) = &mut self.pages[page] else { continue };
            let range = page.first..page.first + PAGE;
            let mut bounds: Option<(Vec3, Vec3)> = None;
            for (row, still) in mirror[range.start as usize..range.end as usize].iter_mut().zip(&page.rows) {
                let Some(still) = still else {
                    *row = super::bulk::EMPTY;
                    continue;
                };
                let mesh = gpu.mesh_index(still.asset, still.mesh);
                let motion = extracted.motion(&still.material);
                if let Some((low, high)) = mesh.and_then(|mesh| gpu.mesh_aabb(mesh)) {
                    let (low, high) = super::bulk::world_aabb(&still.world_from_local, low, high);
                    let (low, high) = (low - motion.margin, high + motion.margin);
                    bounds = Some(bounds.map_or((low, high), |(a, b)| (a.min(low), b.max(high))));
                }
                let mut local_from_world = Mat4::from(still.world_from_local.inverse()).to_cols_array_2d();
                // It does not move: that is where the shaders read by how much (`instance_shift`).
                local_from_world[3][3] = 0.0;
                *row = GpuInstance {
                    world_from_local: Mat4::from(still.world_from_local).to_cols_array_2d(),
                    local_from_world,
                    mesh: mesh.unwrap_or(NO_MESH),
                    _pad: [slot(still.material), 0, motion_flags(motion, 0.0)],
                };
            }
            page.bounds = bounds;
            dirty.push(range);
        }
    }

    /// The pages with something to draw: where they are in the buffer, and in the world.
    pub(crate) fn ranges(&self) -> impl Iterator<Item = (u32, Vec3, Vec3)> + '_ {
        self.pages.iter().flatten().filter_map(|page| page.bounds.map(|(low, high)| (page.first, low, high)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn still(id: u64, at: Vec3) -> Still {
        Still { entity: Entity::from_bits(id), asset: AssetId::default(), mesh: 0, world_from_local: Affine3A::from_translation(at), material: InstanceMaterial::Fallback }
    }

    struct Buffer {
        settled: Settled,
        free: RangeAllocator,
        end: u32,
    }

    impl Buffer {
        fn new() -> Self {
            Self { settled: Settled::default(), free: RangeAllocator::default(), end: 1 }
        }

        fn settle(&mut self, still: Still) -> bool {
            self.settled.settle(still, &mut self.free, &mut self.end, 1000)
        }

        fn lift(&mut self, id: u64) -> Option<Still> {
            self.settled.lift(Entity::from_bits(id), &mut self.free)
        }

        fn page(&self, id: u64) -> usize {
            self.settled.at[&Entity::from_bits(id)].0
        }

        fn indices(&self, ids: impl IntoIterator<Item = u64>) -> Vec<u32> {
            ids.into_iter().filter_map(|id| self.settled.index_of(Entity::from_bits(id))).collect()
        }
    }

    #[test]
    fn who_stands_near_shares_a_page() {
        let mut buffer = Buffer::new();
        // Thirty here and thirty half a kilometre away: one page is enough for all.
        for id in 1..=60 {
            assert!(buffer.settle(still(id, Vec3::new(if id <= 30 { 1.0 } else { 500.0 }, 2.0, 0.0))));
        }
        assert_eq!(buffer.indices(1..=60), (1..61).collect::<Vec<u32>>());
        // One more than it holds: each side has its own.
        for id in 61..=65 {
            buffer.settle(still(id, Vec3::new(2.0, 2.0, 0.0)));
        }
        let (here, there) = (buffer.page(1), buffer.page(31));
        assert!((1..=30).chain(61..=65).all(|id| buffer.page(id) == here) && (31..=60).all(|id| buffer.page(id) == there) && here != there);
        assert_eq!(buffer.settled.len(), 65);
        let all: std::collections::HashSet<u32> = buffer.indices(1..=65).into_iter().collect();
        assert_eq!(all.len(), 65, "each has a row of its own");
        // The same again: nothing to write.
        buffer.settled.changed.clear();
        buffer.settle(still(3, Vec3::new(1.0, 2.0, 0.0)));
        assert!(buffer.settled.changed.is_empty());
        // A small move stays where it is; a large one goes to another page.
        buffer.settle(still(3, Vec3::new(1.5, 2.0, 0.0)));
        assert_eq!(buffer.settled.changed.iter().copied().collect::<Vec<_>>(), [here]);
        buffer.settle(still(3, Vec3::new(500.0, 0.0, 0.0)));
        assert_eq!(buffer.page(3), there);
    }

    #[test]
    fn many_in_one_spot_have_several_pages() {
        let mut buffer = Buffer::new();
        for id in 1..=200 {
            assert!(buffer.settle(still(id, Vec3::splat(1.0))));
        }
        let rows: std::collections::HashSet<u32> = buffer.indices(1..=200).into_iter().collect();
        assert_eq!(rows.len(), 200);
        assert_eq!(buffer.settled.pages.iter().flatten().count(), 4);
        for id in 1..=200 {
            assert!(buffer.lift(id).is_some());
        }
        assert!(buffer.settled.places.is_empty(), "nothing is left of the places it was in");
    }

    #[test]
    fn an_empty_page_gives_its_room_back() {
        let mut buffer = Buffer::new();
        buffer.settle(still(1, Vec3::ZERO));
        buffer.settle(still(2, Vec3::splat(-3000.0)));
        assert_eq!((buffer.indices([1, 2]), buffer.end), (vec![1, 65], 129));
        let old = buffer.lift(2).unwrap();
        assert_eq!(old.entity, Entity::from_bits(2));
        assert_eq!(std::mem::take(&mut buffer.free.emptied), [65..129]);
        assert!(buffer.lift(2).is_none());
        // Another place takes the room.
        buffer.settle(still(3, Vec3::splat(5000.0)));
        assert_eq!((buffer.indices([3]), buffer.end), (vec![65], 129));
        buffer.lift(1);
        assert_eq!((buffer.settled.len(), buffer.settled.materials.len()), (1, 1));
        buffer.lift(3);
        assert!(buffer.settled.is_empty() && buffer.settled.materials.is_empty() && buffer.settled.places.is_empty());
    }

    #[test]
    fn there_is_a_limit() {
        let mut buffer = Buffer::new();
        for id in 0..15 {
            assert!(buffer.settle(still(id + 1, Vec3::splat(id as f32 * 2000.0))));
        }
        assert!(!buffer.settle(still(99, Vec3::splat(-9999.0))), "961 of 1000 are taken");
        assert_eq!(buffer.end, 961);
        assert!(buffer.settle(still(98, Vec3::ZERO)), "in a page that is there");
        assert!(buffer.settled.index_of(Entity::from_bits(99)).is_none() && buffer.free.is_full());
    }

    /// Whatever comes, moves and goes, every instance has a row of its own where it stands.
    #[test]
    fn nobody_is_lost() {
        let mut buffer = Buffer { settled: Settled::default(), free: RangeAllocator::default(), end: 1 };
        let mut there: HashMap<u64, Vec3> = HashMap::new();
        let mut seed = 7u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        for _ in 0..20_000 {
            let id = u64::from(next() % 3000) + 1;
            if next() % 3 == 0 {
                assert_eq!(buffer.lift(id).is_some(), there.remove(&id).is_some());
            } else {
                // Crowded in the middle, a few far away.
                let far = if next() % 20 == 0 { 4000.0 } else { 40.0 };
                let mut along = || (next() % 1000) as f32 / 1000.0 * far - far / 2.0;
                let at = Vec3::new(along(), along(), along() * 0.1);
                assert!(buffer.settled.settle(still(id, at), &mut buffer.free, &mut buffer.end, 1_000_000));
                there.insert(id, at);
            }
        }
        assert_eq!(buffer.settled.len(), there.len());
        let rows: std::collections::HashSet<u32> = buffer.indices(there.keys().copied()).into_iter().collect();
        assert_eq!(rows.len(), there.len());
        for (id, at) in &there {
            assert_eq!(Vec3::from(buffer.settled.get(Entity::from_bits(*id)).unwrap().world_from_local.translation), *at);
            let page = buffer.settled.pages[buffer.settled.at[&Entity::from_bits(*id)].0].as_ref().unwrap();
            assert_eq!(page.place, place_of(*at, page.place.0));
        }
        let pages = buffer.settled.pages.iter().flatten().count();
        assert!(pages < there.len() / 8, "{pages} pages for {} instances", there.len());
        for id in there.keys() {
            buffer.lift(*id);
        }
        assert!(buffer.settled.places.is_empty() && buffer.settled.pages.iter().all(Option::is_none));
    }
}
