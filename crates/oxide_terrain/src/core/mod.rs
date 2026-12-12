//! Il terreno senza Bevy: dati, formato su disco, LOD, raycast, pennelli,
//! import delle heightmap. Tutto si prova senza finestra né GPU.
//!
//! Conventions: the grid is centred on the entity, column `x` grows along +X
//! (forward) and row `y` along +Y (right), as Unreal reads a heightmap; heights
//! go along Z. Every square is split by the diagonal from `(x, y+1)` to
//! `(x+1, y)`: it is the one of Rapier's heightfield, so what is drawn, what is
//! touched and what is clicked are the same surface.

pub mod brush;
pub mod data;
pub mod foliage;
pub mod heightmap;
pub mod journal;
pub mod lod;
pub mod raycast;

pub use data::{PaintedPlant, Scale, TerrainData};
pub use journal::{Content, Dirty};

use bevy::math::{IVec2, UVec2};
use oxide_protocol::terrain::CHUNK_QUADS;

/// Un rettangolo di campioni, estremi compresi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub min: UVec2,
    pub max: UVec2,
}

impl Rect {
    pub fn full(size: UVec2) -> Self {
        Self { min: UVec2::ZERO, max: size - UVec2::ONE }
    }

    pub fn union(self, other: Self) -> Self {
        Self { min: self.min.min(other.min), max: self.max.max(other.max) }
    }

    /// Il rettangolo allargato di `by` campioni, dentro la griglia.
    pub fn grown(self, by: u32, size: UVec2) -> Self {
        Self { min: self.min.saturating_sub(UVec2::splat(by)), max: (self.max + UVec2::splat(by)).min(size - UVec2::ONE) }
    }

    /// Il rettangolo tra due angoli qualsiasi, se tocca la griglia.
    pub fn clipped(min: IVec2, max: IVec2, size: UVec2) -> Option<Self> {
        let last = size.as_ivec2() - IVec2::ONE;
        if min.x > last.x || min.y > last.y || max.x < 0 || max.y < 0 || min.x > max.x || min.y > max.y {
            return None;
        }
        Some(Self { min: min.max(IVec2::ZERO).as_uvec2(), max: max.min(last).as_uvec2() })
    }

    pub fn size(self) -> UVec2 {
        self.max - self.min + UVec2::ONE
    }

    /// I chunk che contengono almeno un campione del rettangolo. Un campione
    /// sul bordo appartiene a tutti i chunk che lo toccano.
    pub fn chunks(self, chunks: UVec2) -> impl Iterator<Item = UVec2> + use<> {
        let first = UVec2::new(self.min.x.saturating_sub(1), self.min.y.saturating_sub(1)) / CHUNK_QUADS;
        let last = (self.max / CHUNK_QUADS).min(chunks - UVec2::ONE);
        (first.y..=last.y).flat_map(move |y| (first.x..=last.x).map(move |x| UVec2::new(x, y)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_samples_touch_both_chunks() {
        let at = |x| Rect { min: UVec2::new(x, 3), max: UVec2::new(x, 3) }.chunks(UVec2::new(3, 1)).map(|c| c.x).collect::<Vec<_>>();
        assert_eq!(at(64), [0, 1]);
        assert_eq!(at(63), [0]);
        assert_eq!(at(65), [1]);
        assert_eq!(at(192), [2]);
    }
}
