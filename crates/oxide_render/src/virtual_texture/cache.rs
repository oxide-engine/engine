//! Which pages are in video memory, and where: the part that the runtime virtual texture
//! of the ground and the streaming virtual textures share. It does not know the GPU.
//!
//! - A **space** is a pyramid of pages with a place in the page table: a texture cut into
//!   tiles ([`Shape::Grid`]) or the ground around the camera ([`Shape::Window`]).
//! - The **page table** has a word per page of every space: 0 for a page that is not there,
//!   otherwise its slot in the atlas and how far its appearance is ([`entry`]). Who reads it
//!   starts from the level it wants and goes up to the first page that is there: a missing
//!   page is seen as blur, never as a hole.
//! - A **pool** is an atlas of slots of the same size. When it is full the page nobody
//!   asked for since the longest time leaves its slot.
//!
//! Asking for a page keeps its ancestors too, so a page never outlives the coarser one that
//! stands behind it.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};

use bevy::math::{IVec2, UVec2};

pub use crate::texture_files::tiles::{BORDER, PAGE, SLOT};

/// Bit of an entry of the page table whose page is there.
pub const RESIDENT: u32 = 1 << 31;
/// Bit of an entry whose page no longer shows what is there now: see [`PageCache::mark`].
pub const OLD: u32 = 1 << 30;
/// Bit of an entry that means what its owner wants: the ground has it on the pages with
/// something drawn over their layers.
pub const COVERED: u32 = 1 << 29;
/// Steps in which a page appears over the coarser one.
pub const FADE_STEPS: u32 = 31;
const FADE_SHIFT: u32 = 16;
/// Slots that an entry can tell apart.
pub const MAX_SLOTS: u32 = 1 << FADE_SHIFT;

/// Frames without a request after which a page may leave its slot. The requests come from a
/// pixel out of 8×8, another one at every frame: in 64 frames all have been asked.
pub const HOLD: u32 = 70;
/// The same when there is no other slot: only what a few pixels see is asked for less often,
/// and giving it up is better than showing everything coarser. While the camera moves the
/// pages it has just left are many.
const HOLD_FULL: u32 = 24;
/// How much of a level is given up at once when the pool does not hold what is seen.
const BIAS_STEP: f32 = 0.25;
const MAX_BIAS: f32 = 6.0;
/// Frames between two changes of the bias: the time for the requests to follow it.
const BIAS_PERIOD: u32 = 16;
/// How many more pages a step back takes, a little more than the 1.41 of a quarter of a level.
const BIAS_ROOM: f32 = 1.5;
/// Frames without a page out of place before a step back.
const BIAS_REST: u32 = 60;

const NONE: u32 = u32::MAX;

/// An entry of the page table for a page in `slot`; `fade` from 0, still invisible, to
/// [`FADE_STEPS`].
pub fn entry(slot: u32, fade: u32) -> u32 {
    RESIDENT | fade.min(FADE_STEPS) << FADE_SHIFT | slot
}

/// The slot of an entry whose page is there.
pub fn slot_of(entry: u32) -> Option<u32> {
    (entry & RESIDENT != 0).then_some(entry & (MAX_SLOTS - 1))
}

/// A page of a space. Level 0 is the finest one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Page {
    pub level: u32,
    pub x: i32,
    pub y: i32,
}

impl Page {
    pub fn new(level: u32, at: IVec2) -> Self {
        Self { level, x: at.x, y: at.y }
    }

    pub fn at(&self) -> IVec2 {
        IVec2::new(self.x, self.y)
    }
}

/// The pyramid of a texture: each level half as large as the one before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    /// Per level: pages per side, and how many pages there are before it.
    levels: Vec<(UVec2, u32)>,
    len: u32,
}

impl Grid {
    /// `size`: texels of level 0. `levels`: how many levels are cut into pages.
    pub fn new(size: UVec2, levels: u32) -> Self {
        let mut before = 0;
        let levels = (0..levels)
            .map(|level| {
                let pages = grid_pages(size, level);
                let first = before;
                before += pages.x * pages.y;
                (pages, first)
            })
            .collect();
        Self { levels, len: before }
    }
}

/// Pages per side of a level of a texture of `size` texels.
pub fn grid_pages(size: UVec2, level: u32) -> UVec2 {
    (size >> level).max(UVec2::ONE).map(|side| side.div_ceil(PAGE))
}

/// A square window of pages per level, all around the same point. Its cells are used again
/// and again: a page is always in the same cell, wherever the window is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// Pages per side, a power of two.
    pub side: u32,
    /// The first page of each level.
    pub origins: Vec<IVec2>,
}

impl Window {
    fn holds(&self, page: Page) -> bool {
        self.origins.get(page.level as usize).is_some_and(|&origin| {
            let from = page.at() - origin;
            from.cmpge(IVec2::ZERO).all() && from.cmplt(IVec2::splat(self.side as i32)).all()
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Grid(Grid),
    Window(Window),
}

impl Shape {
    /// Words it takes in the page table.
    pub fn len(&self) -> u32 {
        match self {
            Self::Grid(grid) => grid.len,
            Self::Window(window) => window.side * window.side * window.origins.len() as u32,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Where a page is among the words of the space.
    pub fn index(&self, page: Page) -> Option<u32> {
        match self {
            Self::Grid(grid) => {
                let &(pages, first) = grid.levels.get(page.level as usize)?;
                let inside = page.x >= 0 && page.y >= 0 && page.x < pages.x as i32 && page.y < pages.y as i32;
                inside.then(|| first + page.y as u32 * pages.x + page.x as u32)
            }
            Self::Window(window) => window.holds(page).then(|| {
                let cell = page.at().map(|v| v.rem_euclid(window.side as i32)).as_uvec2();
                (page.level * window.side + cell.y) * window.side + cell.x
            }),
        }
    }

    /// The page a word of the space is about.
    pub fn page(&self, index: u32) -> Option<Page> {
        match self {
            Self::Grid(grid) => {
                let level = grid.levels.partition_point(|&(_, first)| first <= index).checked_sub(1)?;
                let (pages, first) = grid.levels[level];
                let at = index - first;
                (at < pages.x * pages.y).then(|| Page { level: level as u32, x: (at % pages.x) as i32, y: (at / pages.x) as i32 })
            }
            Self::Window(window) => {
                let level = index / (window.side * window.side);
                let origin = *window.origins.get(level as usize)?;
                let cell = IVec2::new((index % window.side) as i32, (index / window.side % window.side) as i32);
                let side = window.side as i32;
                Some(Page::new(level, origin + (cell - origin).map(|v| v.rem_euclid(side))))
            }
        }
    }

    /// The coarser page that covers a page.
    fn parent(&self, page: Page) -> Option<Page> {
        let mut parent = Page { level: page.level + 1, x: page.x >> 1, y: page.y >> 1 };
        if let Self::Grid(grid) = self {
            // A side that is not a power of two leaves half a page at the end.
            let (pages, _) = *grid.levels.get(parent.level as usize)?;
            parent.x = parent.x.min(pages.x as i32 - 1);
            parent.y = parent.y.min(pages.y as i32 - 1);
        }
        self.index(parent).map(|_| parent)
    }
}

/// The slots of an atlas, from the one asked for the longest time ago.
#[derive(Debug)]
struct Pool {
    /// The page (a word of the table) in each slot, or [`NONE`].
    pages: Vec<u32>,
    before: Vec<u32>,
    after: Vec<u32>,
    oldest: u32,
    newest: u32,
    free: Vec<u32>,
    stats: PoolStats,
    bias: f32,
    bias_at: u32,
}

/// How a pool is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PoolStats {
    pub slots: u32,
    pub resident: u32,
    /// Pages asked for in the last frame, and the ones of them that were not there.
    pub wanted: u32,
    pub missing: u32,
    /// Pages that came and went in the last frame.
    pub installed: u32,
    pub evicted: u32,
    /// Pages that found no slot in the last frame: all were in use.
    pub starved: u32,
    /// Levels given up everywhere, because what is seen does not fit.
    pub bias: f32,
}

impl Pool {
    fn new(slots: u32) -> Self {
        let slots = slots.clamp(1, MAX_SLOTS);
        Self {
            pages: vec![NONE; slots as usize],
            before: vec![NONE; slots as usize],
            after: vec![NONE; slots as usize],
            oldest: NONE,
            newest: NONE,
            free: (0..slots).rev().collect(),
            stats: PoolStats { slots, ..Default::default() },
            bias: 0.0,
            bias_at: 0,
        }
    }

    fn unlink(&mut self, slot: u32) {
        let (before, after) = (self.before[slot as usize], self.after[slot as usize]);
        match before {
            NONE => self.oldest = after,
            _ => self.after[before as usize] = after,
        }
        match after {
            NONE => self.newest = before,
            _ => self.before[after as usize] = before,
        }
    }

    fn push(&mut self, slot: u32) {
        (self.before[slot as usize], self.after[slot as usize]) = (self.newest, NONE);
        match self.newest {
            NONE => self.oldest = slot,
            newest => self.after[newest as usize] = slot,
        }
        self.newest = slot;
    }

    fn touch(&mut self, slot: u32) {
        if self.newest != slot {
            self.unlink(slot);
            self.push(slot);
        }
    }

    fn release(&mut self, slot: u32) {
        self.unlink(slot);
        self.pages[slot as usize] = NONE;
        self.free.push(slot);
        self.stats.resident -= 1;
    }
}

/// A space in the page table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SpaceId(u32);

impl SpaceId {
    /// The first word of the space in the page table.
    pub fn first(self) -> u32 {
        self.0
    }
}

#[derive(Debug)]
struct Space {
    shape: Shape,
    pool: usize,
}

/// A page to bring in, with where it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub space: SpaceId,
    pub page: Page,
    pub slot: u32,
}

/// The page table with its spaces and its pools.
#[derive(Debug, Default)]
pub struct PageCache {
    table: Vec<u32>,
    /// The last frame each page was asked for.
    asked: Vec<u32>,
    /// Words of the table that changed since [`Self::take_changes`].
    changed: Vec<u32>,
    spaces: BTreeMap<u32, Space>,
    pools: Vec<Pool>,
    /// Pages that are appearing: word of the table and frame they came.
    appearing: Vec<(u32, u32)>,
    /// Pages asked for that are not there, with how many levels finer the ones that were wanted
    /// over them are.
    missing: HashMap<u32, u32>,
    frame: u32,
}

impl PageCache {
    /// An atlas of `slots` pages; returns its number.
    pub fn add_pool(&mut self, slots: u32) -> usize {
        self.pools.push(Pool::new(slots));
        self.pools.len() - 1
    }

    /// Changes the size of an atlas: its pages are gone.
    pub fn resize_pool(&mut self, pool: usize, slots: u32) {
        let gone = std::mem::replace(&mut self.pools[pool], Pool::new(slots));
        for index in gone.pages.into_iter().filter(|&page| page != NONE) {
            self.set(index, 0);
        }
        let spaces = &self.spaces;
        self.appearing.retain(|&(index, _)| space_at(spaces, index).is_some_and(|(_, space)| space.pool != pool));
    }

    /// Gives an atlas more slots: its pages stay where they are.
    pub fn grow_pool(&mut self, pool: usize, slots: u32) {
        let pool = &mut self.pools[pool];
        let had = pool.pages.len() as u32;
        let slots = slots.clamp(had, MAX_SLOTS);
        for list in [&mut pool.pages, &mut pool.before, &mut pool.after] {
            list.resize(slots as usize, NONE);
        }
        pool.free.splice(0..0, (had..slots).rev());
        pool.stats.slots = slots;
    }

    pub fn slots(&self, pool: usize) -> u32 {
        self.pools[pool].pages.len() as u32
    }

    /// Words of the page table.
    pub fn table(&self) -> &[u32] {
        &self.table
    }

    /// Finds room in the table for a space. The table grows when there is none.
    pub fn add_space(&mut self, shape: Shape, pool: usize) -> SpaceId {
        let len = shape.len().max(1);
        let mut first = 0;
        for (&at, space) in &self.spaces {
            if at - first >= len {
                break;
            }
            first = at + space.shape.len().max(1);
        }
        let end = (first + len) as usize;
        if self.table.len() < end {
            self.table.resize(end, 0);
            self.asked.resize(end, 0);
        }
        self.asked[first as usize..end].fill(0);
        self.spaces.insert(first, Space { shape, pool });
        SpaceId(first)
    }

    pub fn remove_space(&mut self, id: SpaceId) {
        self.clear_space(id);
        if let Some(space) = self.spaces.remove(&id.0) {
            let gone = id.0..id.0 + space.shape.len();
            self.missing.retain(|index, _| !gone.contains(index));
        }
    }

    /// Forgets the pages of a space.
    pub fn clear_space(&mut self, id: SpaceId) {
        let Some(space) = self.spaces.get(&id.0) else { return };
        for index in id.0..id.0 + space.shape.len() {
            self.evict(index);
        }
    }

    pub fn shape(&self, id: SpaceId) -> Option<&Shape> {
        self.spaces.get(&id.0).map(|space| &space.shape)
    }

    /// Moves the windows of a space. The pages that stay outside leave.
    pub fn follow(&mut self, id: SpaceId, origins: Vec<IVec2>) {
        let Some(space) = self.spaces.get_mut(&id.0) else { return };
        let Shape::Window(window) = &mut space.shape else { return };
        let new = Window { side: window.side, origins };
        if *window == new {
            return;
        }
        let old = std::mem::replace(window, new.clone());
        let per_level = old.side * old.side;
        let still: Vec<bool> = new.origins.iter().enumerate().map(|(level, origin)| old.origins.get(level) == Some(origin)).collect();
        let old = Shape::Window(old);
        for level in (0..new.origins.len() as u32).filter(|&level| !still[level as usize]) {
            for index in level * per_level..(level + 1) * per_level {
                let here = self.table[(id.0 + index) as usize] != 0;
                if here && old.page(index).is_none_or(|page| !new.holds(page)) {
                    self.evict(id.0 + index);
                }
            }
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1).max(1);
        self.missing.clear();
        for pool in &mut self.pools {
            pool.stats = PoolStats { slots: pool.stats.slots, resident: pool.stats.resident, bias: pool.bias, ..Default::default() };
        }
        // The pages on their way in are a step more visible.
        let mut appearing = std::mem::take(&mut self.appearing);
        appearing.retain(|&(index, since)| {
            let now = self.table[index as usize];
            let Some(slot) = slot_of(now) else { return false };
            let fade = self.frame.wrapping_sub(since) * FADE_PER_FRAME;
            self.set(index, entry(slot, fade) | now & (OLD | COVERED));
            fade < FADE_STEPS
        });
        self.appearing = appearing;
    }

    /// Somebody wants a page: the word of the table it has. Its ancestors are wanted too.
    pub fn ask(&mut self, index: u32) {
        let Some((id, space)) = space_at(&self.spaces, index) else { return };
        let pool = &mut self.pools[space.pool];
        let Some(mut page) = space.shape.page(index - id.0) else { return };
        let (mut index, wanted) = (index, page.level);
        loop {
            let asked = &mut self.asked[index as usize];
            let already = *asked == self.frame;
            *asked = self.frame;
            match slot_of(self.table[index as usize]) {
                Some(_) if already => return,
                Some(slot) => pool.touch(slot),
                None => {
                    let above = page.level - wanted;
                    match self.missing.entry(index) {
                        // From here on somebody who wanted finer pages has passed.
                        Entry::Occupied(entry) if *entry.get() >= above => return,
                        Entry::Occupied(mut entry) => *entry.get_mut() = above,
                        Entry::Vacant(entry) => {
                            entry.insert(above);
                            pool.stats.missing += 1;
                        }
                    }
                }
            }
            let Some(parent) = space.shape.parent(page) else { return };
            page = parent;
            let Some(at) = space.shape.index(page) else { return };
            index = id.0 + at;
        }
    }

    /// Like [`Self::ask`], for who knows the page.
    pub fn ask_page(&mut self, id: SpaceId, page: Page) {
        if let Some(at) = self.spaces.get(&id.0).and_then(|space| space.shape.index(page)) {
            self.ask(id.0 + at);
        }
    }

    /// The pages asked for in this frame that are not there. First where what is seen is the
    /// farthest from what is wanted, whatever its level: after a jump of the camera the ground
    /// at its feet does not wait for the mountains. A page always comes after the coarser one
    /// behind it.
    pub fn missing(&self) -> Vec<(SpaceId, Page)> {
        let mut pages: Vec<_> = self
            .missing
            .iter()
            .filter_map(|(&index, &above)| {
                let (id, space) = space_at(&self.spaces, index)?;
                let page = space.shape.page(index - id.0)?;
                Some((std::cmp::Reverse((above, page.level)), index, (id, page)))
            })
            .collect();
        pages.sort_unstable_by_key(|&(order, index, _)| (order, index));
        pages.into_iter().map(|(.., page)| page).collect()
    }

    /// Whether a page is there.
    pub fn is_resident(&self, id: SpaceId, page: Page) -> bool {
        self.index_of(id, page).is_some_and(|index| self.table[index as usize] != 0)
    }

    /// The slot a page is in.
    pub fn slot(&self, id: SpaceId, page: Page) -> Option<u32> {
        self.index_of(id, page).and_then(|index| slot_of(self.table[index as usize]))
    }

    fn index_of(&self, id: SpaceId, page: Page) -> Option<u32> {
        Some(id.0 + self.spaces.get(&id.0)?.shape.index(page)?)
    }

    /// Gives a slot to a page that is ready to be written there. `None` when it cannot be
    /// seen (the coarser page is not there, the page is known already) or when every slot is
    /// in use.
    pub fn place(&mut self, id: SpaceId, page: Page) -> Option<Placed> {
        let space = self.spaces.get(&id.0)?;
        let index = id.0 + space.shape.index(page)?;
        if self.table[index as usize] != 0 {
            return None;
        }
        if let Some(parent) = space.shape.parent(page)
            && !self.is_resident(id, parent)
        {
            return None;
        }
        let number = space.pool;
        let slot = match self.pools[number].free.pop() {
            Some(slot) => slot,
            None => {
                let pool = &mut self.pools[number];
                let oldest = pool.oldest;
                let owner = pool.pages[oldest as usize];
                if self.frame.wrapping_sub(self.asked[owner as usize]) <= HOLD_FULL {
                    pool.stats.starved += 1;
                    return None;
                }
                self.evict(owner);
                self.pools[number].free.pop()?
            }
        };
        let pool = &mut self.pools[number];
        pool.pages[slot as usize] = index;
        pool.push(slot);
        pool.stats.resident += 1;
        pool.stats.installed += 1;
        self.asked[index as usize] = self.frame;
        self.set(index, entry(slot, 0));
        self.appearing.push((index, self.frame));
        Some(Placed { space: id, page, slot })
    }

    /// Takes a page out of its slot, with the finer ones over it: none may be seen without
    /// what stands behind.
    fn evict(&mut self, index: u32) {
        let Some(slot) = slot_of(self.table[index as usize]) else { return };
        let Some((id, space)) = space_at(&self.spaces, index) else { return };
        let number = space.pool;
        let page = space.shape.page(index - id.0);
        self.pools[number].release(slot);
        self.pools[number].stats.evicted += 1;
        self.set(index, 0);
        let Some(page) = page.filter(|page| page.level > 0) else { return };
        for k in 0..4 {
            let child = Page { level: page.level - 1, x: page.x * 2 + (k & 1), y: page.y * 2 + (k >> 1) };
            if let Some(child) = self.index_of(id, child) {
                self.evict(child);
            }
        }
    }

    /// Sets a bit of a page that is there: [`OLD`] when it is out of date, and who reads it may
    /// have something better to show until it is drawn again, or [`COVERED`].
    pub fn mark(&mut self, id: SpaceId, page: Page, bit: u32, on: bool) {
        if let Some(index) = self.index_of(id, page)
            && let now @ 1.. = self.table[index as usize]
        {
            self.set(index, if on { now | bit } else { now & !bit });
        }
    }

    /// Throws away a page that is out of date.
    pub fn forget(&mut self, id: SpaceId, page: Page) {
        if let Some(index) = self.index_of(id, page) {
            self.evict(index);
        }
    }

    /// The pages of a space that are there, with whether somebody still looks at them.
    pub fn residents(&self, id: SpaceId) -> Vec<(Page, u32, bool)> {
        let Some(space) = self.spaces.get(&id.0) else { return Vec::new() };
        (0..space.shape.len())
            .filter_map(|at| {
                let index = (id.0 + at) as usize;
                let seen = self.frame.wrapping_sub(self.asked[index]) <= HOLD;
                Some((space.shape.page(at)?, slot_of(self.table[index])?, seen))
            })
            .collect()
    }

    /// At the end of a frame: how many levels every request of a pool must give up for what
    /// is seen to fit. It goes up while pages find no slot, and comes back slowly.
    pub fn balance(&mut self, pool: usize) -> f32 {
        let frame = self.frame;
        let asked = &self.asked;
        let pool = &mut self.pools[pool];
        let seen = pool.pages.iter().filter(|&&page| page != NONE && frame.wrapping_sub(asked[page as usize]) <= HOLD_FULL).count();
        pool.stats.wanted = seen as u32 + pool.stats.missing;
        if frame.wrapping_sub(pool.bias_at) >= BIAS_PERIOD {
            if pool.stats.starved > 0 {
                pool.bias = (pool.bias + BIAS_STEP).min(MAX_BIAS);
                pool.bias_at = frame;
            } else if pool.bias > 0.0 && frame.wrapping_sub(pool.bias_at) >= BIAS_REST {
                if seen as f32 * BIAS_ROOM < pool.pages.len() as f32 {
                    pool.bias = (pool.bias - BIAS_STEP).max(0.0);
                    pool.bias_at = frame;
                }
            }
        }
        pool.stats.bias = pool.bias;
        pool.bias
    }

    pub fn stats(&self, pool: usize) -> PoolStats {
        self.pools[pool].stats
    }

    fn set(&mut self, index: u32, value: u32) {
        let word = &mut self.table[index as usize];
        if *word != value {
            *word = value;
            self.changed.push(index);
        }
    }

    /// The runs of words of the table that changed since the last call.
    pub fn take_changes(&mut self) -> Vec<std::ops::Range<usize>> {
        /// Words written again rather than beginning another write.
        const GAP: usize = 64;
        let mut changed = std::mem::take(&mut self.changed);
        changed.sort_unstable();
        changed.dedup();
        let mut runs: Vec<std::ops::Range<usize>> = Vec::new();
        for index in changed.into_iter().map(|index| index as usize) {
            match runs.last_mut() {
                Some(run) if index < run.end + GAP => run.end = index + 1,
                _ => runs.push(index..index + 1),
            }
        }
        runs
    }
}

/// How much a page appears in a frame: it is whole in eight.
const FADE_PER_FRAME: u32 = 4;

fn space_at(spaces: &BTreeMap<u32, Space>, index: u32) -> Option<(SpaceId, &Space)> {
    let (&first, space) = spaces.range(..=index).next_back()?;
    (index - first < space.shape.len()).then_some((SpaceId(first), space))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(size: u32, levels: u32) -> Shape {
        Shape::Grid(Grid::new(UVec2::splat(size), levels))
    }

    /// Brings in everything that is missing, as the renderers do.
    fn fill(cache: &mut PageCache) -> usize {
        cache.missing().into_iter().filter(|&(id, page)| cache.place(id, page).is_some()).count()
    }

    #[test]
    fn every_page_has_its_word_and_back() {
        let shapes = [
            Shape::Grid(Grid::new(UVec2::new(1000, 300), 4)),
            Shape::Window(Window { side: 8, origins: vec![IVec2::new(-13, 5), IVec2::new(-7, 2), IVec2::new(-4, 1)] }),
        ];
        for shape in shapes {
            let mut seen = std::collections::HashSet::new();
            for index in 0..shape.len() {
                let page = shape.page(index).unwrap();
                assert_eq!(shape.index(page), Some(index), "{page:?}");
                assert!(seen.insert(page));
            }
            assert_eq!(shape.page(shape.len()), None);
        }
    }

    #[test]
    fn the_coarser_page_covers_the_finer_one_also_at_the_border() {
        // 1100 texels: nine pages, then five, then three.
        let shape = grid(1100, 3);
        assert_eq!(grid_pages(UVec2::splat(1100), 0), UVec2::splat(9));
        assert_eq!(shape.parent(Page { level: 0, x: 8, y: 8 }), Some(Page { level: 1, x: 4, y: 4 }));
        assert_eq!(shape.parent(Page { level: 1, x: 4, y: 4 }), Some(Page { level: 2, x: 2, y: 2 }));
        assert_eq!(shape.parent(Page { level: 2, x: 2, y: 2 }), None);
        // The windows around a point: the page behind is always in the next one.
        let around = |eye: IVec2| (0..5).map(|level| (eye >> level) - 4).collect::<Vec<_>>();
        for eye in [IVec2::new(3, -9), IVec2::new(-1, 1000), IVec2::new(777, -778)] {
            let shape = Shape::Window(Window { side: 8, origins: around(eye) });
            for index in 0..64 * 4 {
                let page = shape.page(index).unwrap();
                assert!(shape.parent(page).is_some(), "{page:?} around {eye}");
            }
        }
    }

    #[test]
    fn asking_for_a_page_asks_for_all_that_stands_behind_it() {
        let mut cache = PageCache::default();
        let pool = cache.add_pool(16);
        let id = cache.add_space(grid(1024, 4), pool);
        cache.begin_frame();
        cache.ask_page(id, Page { level: 0, x: 5, y: 2 });
        let missing: Vec<_> = cache.missing().into_iter().map(|(_, page)| (page.level, page.x, page.y)).collect();
        assert_eq!(missing, [(3, 0, 0), (2, 1, 0), (1, 2, 1), (0, 5, 2)], "the coarse ones first");
        assert_eq!(fill(&mut cache), 4);
        assert_eq!(cache.stats(pool).resident, 4);
        cache.begin_frame();
        cache.ask_page(id, Page { level: 0, x: 5, y: 2 });
        assert!(cache.missing().is_empty());
        cache.balance(pool);
        assert_eq!((cache.stats(pool).wanted, cache.stats(pool).missing), (4, 0));
    }

    #[test]
    fn a_page_waits_for_the_one_behind_it() {
        let mut cache = PageCache::default();
        let pool = cache.add_pool(16);
        let id = cache.add_space(grid(512, 3), pool);
        cache.begin_frame();
        assert_eq!(cache.place(id, Page { level: 0, x: 0, y: 0 }), None);
        assert!(cache.place(id, Page { level: 2, x: 0, y: 0 }).is_some());
        assert!(cache.place(id, Page { level: 1, x: 0, y: 0 }).is_some());
        assert!(cache.place(id, Page { level: 0, x: 0, y: 0 }).is_some());
        assert_eq!(cache.place(id, Page { level: 0, x: 0, y: 0 }), None, "it is there already");
    }

    #[test]
    fn the_page_nobody_wants_any_more_leaves_its_slot() {
        let mut cache = PageCache::default();
        // Room for the two coarse levels and one page more.
        let pool = cache.add_pool(3);
        let id = cache.add_space(grid(512, 3), pool);
        let (a, b) = (Page { level: 0, x: 0, y: 0 }, Page { level: 0, x: 1, y: 1 });
        cache.begin_frame();
        cache.ask_page(id, a);
        assert_eq!(fill(&mut cache), 3);
        cache.begin_frame();
        cache.ask_page(id, b);
        assert_eq!(fill(&mut cache), 0, "the other was seen a moment ago");
        assert_eq!(cache.stats(pool).starved, 1);
        for _ in 0..HOLD_FULL + 1 {
            cache.begin_frame();
            cache.ask_page(id, b);
        }
        assert_eq!(fill(&mut cache), 1);
        assert!(cache.is_resident(id, b) && !cache.is_resident(id, a));
        assert!(cache.is_resident(id, Page { level: 1, x: 0, y: 0 }), "what stands behind stays");
        assert_eq!(cache.stats(pool).resident, 3);
    }

    #[test]
    fn what_does_not_fit_is_seen_coarser_and_comes_back() {
        let mut cache = PageCache::default();
        let pool = cache.add_pool(8);
        let id = cache.add_space(grid(1024, 4), pool);
        let mut most = 0.0f32;
        for _ in 0..400 {
            cache.begin_frame();
            // As a shader would: the bias makes it ask for coarser pages.
            let level = cache.stats(pool).bias.ceil() as u32;
            let side = grid_pages(UVec2::splat(1024), level.min(3)).x as i32;
            for y in 0..side {
                for x in 0..side {
                    cache.ask_page(id, Page { level: level.min(3), x, y });
                }
            }
            fill(&mut cache);
            most = most.max(cache.balance(pool));
        }
        assert!(most > 1.0 && most < 3.0, "{most}");
        assert!(cache.stats(pool).resident <= 8);
        // Nobody looks any more.
        for _ in 0..1000 {
            cache.begin_frame();
            cache.balance(pool);
        }
        assert_eq!(cache.balance(pool), 0.0);
    }

    #[test]
    fn what_is_farthest_from_what_is_wanted_goes_first() {
        let mut cache = PageCache::default();
        let pool = cache.add_pool(64);
        let id = cache.add_space(grid(1024, 4), pool);
        cache.begin_frame();
        // The mountains are fine with level 2, the ground at the feet wants level 0.
        cache.ask_page(id, Page { level: 2, x: 1, y: 1 });
        cache.ask_page(id, Page { level: 0, x: 0, y: 0 });
        cache.ask_page(id, Page { level: 1, x: 0, y: 0 });
        let order: Vec<_> = cache.missing().into_iter().map(|(_, page)| (page.level, page.x)).collect();
        assert_eq!(order, [(3, 0), (2, 0), (1, 0), (2, 1), (0, 0)]);
        assert_eq!(cache.stats(pool).missing, 5, "each once");
        assert_eq!(fill(&mut cache), 5);
    }

    #[test]
    fn a_page_appears_little_by_little() {
        let mut cache = PageCache::default();
        let pool = cache.add_pool(4);
        let id = cache.add_space(grid(128, 1), pool);
        cache.begin_frame();
        let placed = cache.place(id, Page { level: 0, x: 0, y: 0 }).unwrap();
        let fade = |cache: &PageCache| cache.table()[id.first() as usize] >> FADE_SHIFT & FADE_STEPS;
        assert_eq!(fade(&cache), 0);
        let mut before = 0;
        for _ in 0..8 {
            cache.begin_frame();
            assert!(fade(&cache) > before);
            before = fade(&cache);
        }
        assert_eq!(before, FADE_STEPS);
        cache.take_changes();
        cache.begin_frame();
        assert!(cache.take_changes().is_empty(), "it changes no more");
        assert_eq!(cache.slot(id, placed.page), Some(placed.slot));
    }

    #[test]
    fn a_window_that_moves_keeps_what_it_still_sees() {
        let mut cache = PageCache::default();
        let pool = cache.add_pool(64);
        let around = |x: i32| vec![IVec2::new(x - 2, -2), IVec2::new((x >> 1) - 2, -2)];
        let id = cache.add_space(Shape::Window(Window { side: 4, origins: around(0) }), pool);
        cache.begin_frame();
        for x in -2..2 {
            cache.ask_page(id, Page { level: 0, x, y: 0 });
        }
        assert_eq!(fill(&mut cache), 6);
        cache.follow(id, around(1));
        assert!(!cache.is_resident(id, Page { level: 0, x: -2, y: 0 }));
        for x in -1..2 {
            assert!(cache.is_resident(id, Page { level: 0, x, y: 0 }), "{x}");
        }
        assert!(!cache.is_resident(id, Page { level: 0, x: 2, y: 0 }), "the cell is of another page now");
        assert_eq!(cache.stats(pool).resident, 5);
        // Somewhere else altogether.
        cache.follow(id, around(100));
        assert_eq!(cache.stats(pool).resident, 0);
        assert!(cache.table().iter().all(|&word| word == 0));
    }

    #[test]
    fn spaces_come_and_go_in_the_same_table() {
        let mut cache = PageCache::default();
        let pool = cache.add_pool(8);
        let first = cache.add_space(grid(256, 2), pool);
        let second = cache.add_space(grid(128, 1), pool);
        assert_eq!((first.first(), second.first()), (0, 5));
        cache.begin_frame();
        cache.ask_page(first, Page { level: 0, x: 1, y: 1 });
        cache.ask_page(second, Page { level: 0, x: 0, y: 0 });
        assert_eq!(fill(&mut cache), 3);
        cache.remove_space(first);
        assert_eq!(cache.stats(pool).resident, 1);
        assert!(cache.is_resident(second, Page { level: 0, x: 0, y: 0 }));
        cache.begin_frame();
        cache.ask(2);
        assert_eq!(cache.missing().len(), 0, "a request that comes late is of nobody");
        assert_eq!(cache.add_space(grid(256, 2), pool).first(), 0, "the room is used again");
        assert_eq!(cache.table().len(), 6);
    }

    #[test]
    fn changes_are_told_in_a_few_runs() {
        let mut cache = PageCache::default();
        let pool = cache.add_pool(64);
        let id = cache.add_space(grid(8192, 1), pool);
        cache.begin_frame();
        for x in [0, 1, 5] {
            cache.place(id, Page { level: 0, x, y: 0 });
        }
        cache.place(id, Page { level: 0, x: 3, y: 40 });
        assert_eq!(cache.take_changes(), [0..6, 2563..2564]);
        assert!(cache.take_changes().is_empty());
        cache.resize_pool(pool, 32);
        assert_eq!(cache.take_changes(), [0..6, 2563..2564]);
        assert_eq!((cache.slots(pool), cache.stats(pool).resident), (32, 0));
    }
}
