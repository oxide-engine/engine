//! Allocator of the surface cache atlas (ch. 03 §3.6).
//!
//! The atlas is divided into physical pages of 128 texels. Cards up to 128
//! texels per side fit inside one page: pages are dedicated to one exact size
//! class (`w × h`, powers of two from 8 to 128) and split into equal slots,
//! like the sub-allocation of the specification. A page becomes free again
//! when its last slot is freed.
//!
//! Difference from the specification (see `docs/patina.md`): no levels beyond
//! 128 texels, so no cards spanning several pages and no virtual page table.

use std::collections::HashMap;

pub const PAGE_SIZE: u32 = 128;
pub const MIN_CARD_SIZE: u32 = 8;
/// Minimum resolution for a card to be kept in the cache.
pub const MIN_VISIBLE_RESOLUTION: u32 = 4;
/// The widest texel of a coarse card, in metres, as long as it has fewer than
/// [`COARSE_MAX_SIZE`] of them.
pub const COARSE_TEXEL: f32 = 1.5;
/// The most texels a side of a coarse card: four of the largest share a page.
pub const COARSE_MAX_SIZE: u32 = 64;

/// A rectangle of the atlas, in texels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AtlasRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

struct SizeClass {
    /// Free slots of the pages already dedicated to this class.
    free: Vec<AtlasRect>,
    /// Dedicated pages and the slots in use in each.
    pages: HashMap<u32, u32>,
}

pub struct PageAllocator {
    pages_per_side: u32,
    free_pages: Vec<u32>,
    classes: HashMap<(u32, u32), SizeClass>,
}

impl PageAllocator {
    pub fn new(atlas_size: u32) -> Self {
        let pages_per_side = (atlas_size / PAGE_SIZE).max(1);
        // Low pages come out first (pop from the tail).
        let free_pages = (0..pages_per_side * pages_per_side).rev().collect();
        Self { pages_per_side, free_pages, classes: HashMap::new() }
    }

    pub fn atlas_size(&self) -> u32 {
        self.pages_per_side * PAGE_SIZE
    }

    pub fn free_page_count(&self) -> usize {
        self.free_pages.len()
    }

    pub fn page_count(&self) -> usize {
        (self.pages_per_side * self.pages_per_side) as usize
    }

    fn page_origin(&self, page: u32) -> (u32, u32) {
        ((page % self.pages_per_side) * PAGE_SIZE, (page / self.pages_per_side) * PAGE_SIZE)
    }

    fn page_of(&self, rect: &AtlasRect) -> u32 {
        (rect.y / PAGE_SIZE) * self.pages_per_side + rect.x / PAGE_SIZE
    }

    /// Whether a card of this size would take a page that no other has.
    pub fn needs_page(&self, w: u32, h: u32) -> bool {
        let size = (w.clamp(MIN_CARD_SIZE, PAGE_SIZE), h.clamp(MIN_CARD_SIZE, PAGE_SIZE));
        self.classes.get(&size).is_none_or(|class| class.free.is_empty())
    }

    /// Allocates `w × h` texels (powers of two between 8 and 128).
    pub fn allocate(&mut self, w: u32, h: u32) -> Option<AtlasRect> {
        debug_assert!(w.is_power_of_two() && h.is_power_of_two());
        let (w, h) = (w.clamp(MIN_CARD_SIZE, PAGE_SIZE), h.clamp(MIN_CARD_SIZE, PAGE_SIZE));
        let class = self.classes.entry((w, h)).or_insert_with(|| SizeClass { free: Vec::new(), pages: HashMap::new() });
        if class.free.is_empty() {
            let page = self.free_pages.pop()?;
            let (ox, oy) = ((page % self.pages_per_side) * PAGE_SIZE, (page / self.pages_per_side) * PAGE_SIZE);
            class.pages.insert(page, 0);
            // In reverse order: the first allocated slot is at the top left.
            for sy in (0..PAGE_SIZE / h).rev() {
                for sx in (0..PAGE_SIZE / w).rev() {
                    class.free.push(AtlasRect { x: ox + sx * w, y: oy + sy * h, w, h });
                }
            }
        }
        let rect = class.free.pop()?;
        let page = (rect.y / PAGE_SIZE) * self.pages_per_side + rect.x / PAGE_SIZE;
        *class.pages.get_mut(&page).expect("page of the class") += 1;
        Some(rect)
    }

    pub fn free(&mut self, rect: AtlasRect) {
        let page = self.page_of(&rect);
        let (ox, oy) = self.page_origin(page);
        let Some(class) = self.classes.get_mut(&(rect.w, rect.h)) else { return };
        let Some(used) = class.pages.get_mut(&page) else { return };
        *used -= 1;
        class.free.push(rect);
        if *used == 0 {
            // Empty page: its slots leave the class and the page becomes free again.
            class.pages.remove(&page);
            class.free.retain(|r| !(r.x >= ox && r.x < ox + PAGE_SIZE && r.y >= oy && r.y < oy + PAGE_SIZE));
            self.free_pages.push(page);
        }
    }
}

/// Desired resolution of a card (ch. 03 §4.3), per axis, in texels.
///
/// `extent` is the half-extents in the plane (metres, already scaled), `distance`
/// the distance of the camera from the card box. `None` if the card is not
/// visible (too small at that distance).
pub fn desired_resolution(extent: [f32; 2], distance: f32, max_resolution: u32) -> Option<(u32, u32)> {
    // Units of the specification: centimetres.
    let e = extent[0].max(extent[1]) * 100.0;
    let d = (distance * 100.0).max(100.0);
    // `min(texelDensityScale * e / d, CardMaxTexelDensity * e)`: maximum density
    // 0.2 texels per unit, reached within 500 units (5 m).
    let size = (100.0 * e / d).min(0.2 * e);
    let snapped = (size as u32).min(max_resolution);
    // Below this threshold the card does not enter the cache (R03-08). The
    // specification gives no default value; 4 texels keeps small objects up to
    // about 15 times their size in distance. It is a rule for an object: a chunk of a
    // large mesh has the coarse cards of its group from there on.
    if snapped < MIN_VISIBLE_RESOLUTION {
        return None;
    }
    Some(in_proportion(extent, snapped.max(MIN_CARD_SIZE).next_power_of_two().min(max_resolution.next_power_of_two())))
}

/// The size of a card that has `long` texels on its longer side: the shorter one in
/// proportion, with a minimum of 8.
fn in_proportion(extent: [f32; 2], long: u32) -> (u32, u32) {
    let ratio = extent[0].min(extent[1]) / extent[0].max(extent[1]).max(1e-6);
    let short = ((long as f32 * ratio) as u32).max(MIN_CARD_SIZE).next_power_of_two().min(long);
    if extent[0] >= extent[1] { (long, short) } else { (short, long) }
}

/// The resolution of a coarse card, whatever its distance: it is captured once, and light
/// from far away does not need more. `extent` as for [`desired_resolution`].
pub fn coarse_resolution(extent: [f32; 2]) -> (u32, u32) {
    let texels = (2.0 * extent[0].max(extent[1]) / COARSE_TEXEL).ceil() as u32;
    in_proportion(extent, texels.clamp(MIN_CARD_SIZE, COARSE_MAX_SIZE).next_power_of_two())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_allocation_shares_pages_and_frees_them() {
        let mut atlas = PageAllocator::new(256);
        assert_eq!(atlas.page_count(), 4);
        let small: Vec<AtlasRect> = (0..256).map(|_| atlas.allocate(8, 8).unwrap()).collect();
        // 256 cards of 8×8 fit in a single page.
        assert_eq!(atlas.free_page_count(), 3);
        let big = atlas.allocate(128, 128).unwrap();
        assert_eq!(atlas.free_page_count(), 2);
        for rect in small {
            atlas.free(rect);
        }
        assert_eq!(atlas.free_page_count(), 3);
        atlas.free(big);
        assert_eq!(atlas.free_page_count(), 4);
        // Everything full: the allocation fails.
        let all: Vec<_> = (0..4).map(|_| atlas.allocate(128, 128).unwrap()).collect();
        assert!(atlas.allocate(8, 8).is_none());
        assert_eq!(all.len(), 4);
    }

    #[test]
    fn rects_do_not_overlap() {
        let mut atlas = PageAllocator::new(512);
        let mut rects = Vec::new();
        for (w, h) in [(8, 8), (16, 8), (32, 128), (64, 64), (128, 16), (8, 64)].iter().cycle().take(60) {
            if let Some(r) = atlas.allocate(*w, *h) {
                rects.push(r);
            }
        }
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let overlap = a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
                assert!(!overlap, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn resolution_follows_distance() {
        // A 2×1 m card: at maximum when near, it disappears when far.
        let near = desired_resolution([1.0, 0.5], 1.0, 128).unwrap();
        assert_eq!(near, (32, 16));
        let far = desired_resolution([1.0, 0.5], 40.0, 128);
        assert!(far.is_none() || far.unwrap().0 <= 8);
        assert!(desired_resolution([1.0, 0.5], 400.0, 128).is_none());
        let huge = desired_resolution([10.0, 10.0], 2.0, 128).unwrap();
        assert_eq!(huge, (128, 128));
        // A chunk of a large mesh loses its own cards at 50 m.
        assert!(desired_resolution([2.0; 2], 49.0, 128).is_some() && desired_resolution([2.0; 2], 51.0, 128).is_none());
    }

    #[test]
    fn coarse_cards_have_a_texel_every_metre_or_so() {
        assert_eq!(coarse_resolution([16.0, 16.0]), (32, 32));
        assert_eq!(coarse_resolution([16.0, 1.5]), (32, 8));
        assert_eq!(coarse_resolution([4.0, 6.0]), (8, 8));
        assert_eq!(coarse_resolution([128.0, 128.0]), (64, 64));
        for side in 1..=90 {
            let extent = side as f32 * 0.5;
            let (w, _) = coarse_resolution([extent; 2]);
            assert!(2.0 * extent / w as f32 <= COARSE_TEXEL, "{extent}");
        }
    }
}
