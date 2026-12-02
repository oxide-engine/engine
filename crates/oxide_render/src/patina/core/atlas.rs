//! Allocatore dell'atlas della surface cache (cap. 03 §3.6).
//!
//! L'atlas è diviso in pagine fisiche da 128 texel. Le card fino a 128 texel per
//! lato stanno dentro una pagina: le pagine si dedicano a una classe di
//! dimensione esatta (`w × h`, potenze di due da 8 a 128) e si dividono in slot
//! uguali, come la sub-allocazione della specifica. Una pagina torna libera
//! quando il suo ultimo slot viene liberato.
//!
//! Differenza dalla specifica (vedi `docs/patina.md`): niente livelli oltre i
//! 128 texel, quindi niente card a più pagine né page table virtuale.

use std::collections::HashMap;

pub const PAGE_SIZE: u32 = 128;
pub const MIN_CARD_SIZE: u32 = 8;
/// Risoluzione minima perché una card sia tenuta nella cache.
pub const MIN_VISIBLE_RESOLUTION: u32 = 4;

/// Un rettangolo dell'atlas, in texel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AtlasRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

struct SizeClass {
    /// Slot liberi delle pagine già dedicate a questa classe.
    free: Vec<AtlasRect>,
    /// Pagine dedicate e slot occupati in ciascuna.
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
        // Le pagine basse escono per prime (pop dalla coda).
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

    /// Alloca `w × h` texel (potenze di due tra 8 e 128).
    pub fn allocate(&mut self, w: u32, h: u32) -> Option<AtlasRect> {
        debug_assert!(w.is_power_of_two() && h.is_power_of_two());
        let (w, h) = (w.clamp(MIN_CARD_SIZE, PAGE_SIZE), h.clamp(MIN_CARD_SIZE, PAGE_SIZE));
        let class = self.classes.entry((w, h)).or_insert_with(|| SizeClass { free: Vec::new(), pages: HashMap::new() });
        if class.free.is_empty() {
            let page = self.free_pages.pop()?;
            let (ox, oy) = ((page % self.pages_per_side) * PAGE_SIZE, (page / self.pages_per_side) * PAGE_SIZE);
            class.pages.insert(page, 0);
            // In ordine inverso: il primo slot allocato è in alto a sinistra.
            for sy in (0..PAGE_SIZE / h).rev() {
                for sx in (0..PAGE_SIZE / w).rev() {
                    class.free.push(AtlasRect { x: ox + sx * w, y: oy + sy * h, w, h });
                }
            }
        }
        let rect = class.free.pop()?;
        let page = (rect.y / PAGE_SIZE) * self.pages_per_side + rect.x / PAGE_SIZE;
        *class.pages.get_mut(&page).expect("pagina della classe") += 1;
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
            // Pagina vuota: i suoi slot escono dalla classe e la pagina torna libera.
            class.pages.remove(&page);
            class.free.retain(|r| !(r.x >= ox && r.x < ox + PAGE_SIZE && r.y >= oy && r.y < oy + PAGE_SIZE));
            self.free_pages.push(page);
        }
    }
}

/// Risoluzione desiderata di una card (cap. 03 §4.3), per asse, in texel.
///
/// `extent` sono le semi-estensioni nel piano (metri, già scalate), `distance` la
/// distanza della camera dal box della card. `None` se la card non è visibile
/// (troppo piccola a quella distanza).
pub fn desired_resolution(extent: [f32; 2], distance: f32, max_resolution: u32) -> Option<(u32, u32)> {
    // Unità della specifica: centimetri.
    let e = extent[0].max(extent[1]) * 100.0;
    let d = (distance * 100.0).max(100.0);
    // `min(texelDensityScale * e / d, CardMaxTexelDensity * e)`: densità massima
    // 0,2 texel per unità, raggiunta entro 500 unità (5 m).
    let size = (100.0 * e / d).min(0.2 * e);
    let snapped = (size as u32).min(max_resolution);
    // Sotto questa soglia la card non entra nella cache (R03-08). La specifica
    // non dà il valore di default; 4 texel tiene gli oggetti piccoli fino a
    // circa 15 volte la loro dimensione di distanza.
    if snapped < MIN_VISIBLE_RESOLUTION {
        return None;
    }
    let snapped = snapped.max(MIN_CARD_SIZE).next_power_of_two().min(max_resolution.next_power_of_two());
    // L'asse più corto in proporzione, con il minimo di 8 texel.
    let ratio = extent[0].min(extent[1]) / extent[0].max(extent[1]).max(1e-6);
    let short = ((snapped as f32 * ratio) as u32).max(MIN_CARD_SIZE).next_power_of_two().min(snapped);
    Some(if extent[0] >= extent[1] { (snapped, short) } else { (short, snapped) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_allocation_shares_pages_and_frees_them() {
        let mut atlas = PageAllocator::new(256);
        assert_eq!(atlas.page_count(), 4);
        let small: Vec<AtlasRect> = (0..256).map(|_| atlas.allocate(8, 8).unwrap()).collect();
        // 256 card da 8×8 stanno in una pagina sola.
        assert_eq!(atlas.free_page_count(), 3);
        let big = atlas.allocate(128, 128).unwrap();
        assert_eq!(atlas.free_page_count(), 2);
        for rect in small {
            atlas.free(rect);
        }
        assert_eq!(atlas.free_page_count(), 3);
        atlas.free(big);
        assert_eq!(atlas.free_page_count(), 4);
        // Tutto pieno: l'allocazione fallisce.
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
        // Una card di 2×1 m: vicina al massimo, lontana scompare.
        let near = desired_resolution([1.0, 0.5], 1.0, 128).unwrap();
        assert_eq!(near, (32, 16));
        let far = desired_resolution([1.0, 0.5], 40.0, 128);
        assert!(far.is_none() || far.unwrap().0 <= 8);
        assert!(desired_resolution([1.0, 0.5], 400.0, 128).is_none());
        let huge = desired_resolution([10.0, 10.0], 2.0, 128).unwrap();
        assert_eq!(huge, (128, 128));
    }
}
