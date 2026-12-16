//! The edits of the terrain, stroke by stroke.
//!
//! An [`Edit`] keeps only the touched tiles (64×64 samples), before and after:
//! undo and redo copy them back. It is used by the editor's undo and by Stop, which
//! brings the terrain back to how it was at Play. The changes to the definition (layers,
//! size) and those that redo the whole grid (import, resizing)
//! are in the same log.

use super::Rect;
use super::data::{PaintedPlant, TerrainData, Weights};
use bevy::math::UVec2;
use oxide_protocol::terrain::TerrainDef;
use std::collections::HashSet;
use std::sync::Arc;

/// Everything that is saved of a terrain. The data sits in an `Arc`: whoever saves or
/// builds in another thread keeps a copy without copying it.
#[derive(Debug, Clone, PartialEq)]
pub struct Content {
    pub def: TerrainDef,
    pub data: Arc<TerrainData>,
}

/// Samples per side of a tile.
pub const TILE: u32 = 64;

/// A tile of samples before and after an edit. The tiles on the last
/// border are smaller.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile<T> {
    pub tile: UVec2,
    pub before: Vec<T>,
    pub after: Vec<T>,
}

/// The plants added and removed of a type.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlantEdit {
    pub kind: String,
    pub added: Vec<PaintedPlant>,
    pub removed: Vec<PaintedPlant>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Edit {
    pub heights: Vec<Tile<u16>>,
    pub weights: Vec<Tile<Weights>>,
    pub plants: Vec<PlantEdit>,
    /// The definition, before and after.
    pub def: Option<Box<(TerrainDef, TerrainDef)>>,
    /// All the data, before and after.
    pub replaced: Option<(Arc<TerrainData>, Arc<TerrainData>)>,
}

/// What changed in the data.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Dirty {
    pub heights: Option<Rect>,
    pub weights: Option<Rect>,
    pub plants: bool,
    /// Layers, heights or vegetation of the definition.
    pub def: bool,
}

impl Dirty {
    pub fn all(size: UVec2) -> Self {
        Self { heights: Some(Rect::full(size)), weights: Some(Rect::full(size)), plants: true, def: true }
    }

    pub fn is_empty(&self) -> bool {
        self.heights.is_none() && self.weights.is_none() && !self.plants && !self.def
    }

    pub fn merge(&mut self, other: Self) {
        let join = |a: Option<Rect>, b: Option<Rect>| match (a, b) {
            (Some(a), Some(b)) => Some(a.union(b)),
            (a, b) => a.or(b),
        };
        self.heights = join(self.heights, other.heights);
        self.weights = join(self.weights, other.weights);
        self.plants |= other.plants;
        self.def |= other.def;
    }
}

/// The samples of a tile that lie in the grid.
pub fn tile_rect(tile: UVec2, size: UVec2) -> Rect {
    let min = tile * TILE;
    Rect { min, max: (min + UVec2::splat(TILE - 1)).min(size - UVec2::ONE) }
}

pub fn read_tile<T: Copy>(values: &[T], size: UVec2, tile: UVec2) -> Vec<T> {
    let rect = tile_rect(tile, size);
    let mut out = Vec::with_capacity((rect.size().x * rect.size().y) as usize);
    for y in rect.min.y..=rect.max.y {
        let row = (y * size.x) as usize;
        out.extend_from_slice(&values[row + rect.min.x as usize..=row + rect.max.x as usize]);
    }
    out
}

fn write_tile<T: Copy>(values: &mut [T], size: UVec2, tile: UVec2, from: &[T]) -> Rect {
    let rect = tile_rect(tile, size);
    let width = rect.size().x as usize;
    for (y, row) in (rect.min.y..=rect.max.y).zip(from.chunks_exact(width)) {
        let start = (y * size.x + rect.min.x) as usize;
        values[start..start + width].copy_from_slice(row);
    }
    rect
}

impl Edit {
    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
            && self.weights.is_empty()
            && self.plants.iter().all(|p| p.added.is_empty() && p.removed.is_empty())
            && self.def.is_none()
            && self.replaced.is_none()
    }

    /// Memory used, for the cap of the log.
    pub fn bytes(&self) -> usize {
        let heights: usize = self.heights.iter().map(|t| t.before.len() * 4).sum();
        let weights: usize = self.weights.iter().map(|t| t.before.len() * 16).sum();
        let plants: usize = self.plants.iter().map(|p| (p.added.len() + p.removed.len()) * 16).sum();
        // The whole copies are shared with nearby edits: one side is counted.
        let whole = self.replaced.as_ref().map_or(0, |(before, _)| before.heights.len() * 10);
        heights + weights + plants + whole
    }

    /// Undoes the edit.
    pub fn undo(&self, content: &mut Content) -> Dirty {
        self.apply(content, true)
    }

    /// Redoes it.
    pub fn redo(&self, content: &mut Content) -> Dirty {
        self.apply(content, false)
    }

    fn apply(&self, content: &mut Content, back: bool) -> Dirty {
        let mut dirty = Dirty::default();
        if let Some(defs) = &self.def {
            content.def = if back { defs.0.clone() } else { defs.1.clone() };
            dirty.def = true;
        }
        if let Some((before, after)) = &self.replaced {
            content.data = if back { before.clone() } else { after.clone() };
            dirty.merge(Dirty::all(content.data.size));
        }
        if self.heights.is_empty() && self.weights.is_empty() && self.plants.is_empty() {
            return dirty;
        }
        let data = Arc::make_mut(&mut content.data);
        let size = data.size;
        for tile in &self.heights {
            let rect = write_tile(&mut data.heights, size, tile.tile, if back { &tile.before } else { &tile.after });
            dirty.merge(Dirty { heights: Some(rect), ..Default::default() });
        }
        for tile in &self.weights {
            let rect = write_tile(&mut data.weights, size, tile.tile, if back { &tile.before } else { &tile.after });
            dirty.merge(Dirty { weights: Some(rect), ..Default::default() });
        }
        for edit in &self.plants {
            let (gone, back_in) = if back { (&edit.added, &edit.removed) } else { (&edit.removed, &edit.added) };
            let plants = data.plants.entry(edit.kind.clone()).or_default();
            remove_plants(plants, gone);
            plants.extend_from_slice(back_in);
            dirty.plants = true;
        }
        dirty
    }
}

fn key(p: &PaintedPlant) -> [u32; 4] {
    [p.position.x, p.position.y, p.scale, p.yaw].map(f32::to_bits)
}

fn remove_plants(plants: &mut Vec<PaintedPlant>, gone: &[PaintedPlant]) {
    if gone.is_empty() {
        return;
    }
    let gone: HashSet<_> = gone.iter().map(key).collect();
    plants.retain(|p| !gone.contains(&key(p)));
}

/// The log of the edits of a terrain.
#[derive(Debug, Default)]
pub struct Journal {
    entries: Vec<Edit>,
    /// How many edits are applied: beyond are those to redo.
    applied: usize,
    /// Edits already thrown away at the bottom, to keep positions stable.
    dropped: usize,
    bytes: usize,
}

/// Memory for the undo of a terrain.
const JOURNAL_BYTES: usize = 512 << 20;

impl Journal {
    /// Adds an edit already applied and returns its number.
    pub fn push(&mut self, edit: Edit) -> usize {
        for old in self.entries.drain(self.applied..) {
            self.bytes -= old.bytes();
        }
        self.bytes += edit.bytes();
        self.entries.push(edit);
        while self.bytes > JOURNAL_BYTES && self.entries.len() > 1 {
            self.bytes -= self.entries.remove(0).bytes();
            self.dropped += 1;
        }
        self.applied = self.entries.len();
        self.position()
    }

    /// How many edits are applied since the beginning.
    pub fn position(&self) -> usize {
        self.dropped + self.applied
    }

    /// Undoes or redoes until `position` edits are applied. If the
    /// log does not reach back that far it stops where it can.
    pub fn seek(&mut self, content: &mut Content, position: usize) -> Dirty {
        let target = position.saturating_sub(self.dropped).min(self.entries.len());
        let mut dirty = Dirty::default();
        while self.applied > target {
            self.applied -= 1;
            dirty.merge(self.entries[self.applied].undo(content));
        }
        while self.applied < target {
            dirty.merge(self.entries[self.applied].redo(content));
            self.applied += 1;
        }
        dirty
    }

    pub fn clear(&mut self) {
        *self = Self { dropped: self.position(), ..Default::default() };
    }
}

#[cfg(test)]
mod tests {
    use super::super::data::tests::hills;
    use super::*;
    use bevy::math::Vec2;

    fn content() -> Content {
        let (def, data) = hills([2, 2]);
        Content { def, data: Arc::new(data) }
    }

    fn edit(content: &mut Content, tile: UVec2, value: u16) -> Edit {
        let before = read_tile(&content.data.heights, content.data.size, tile);
        let after = vec![value; before.len()];
        let edit = Edit { heights: vec![Tile { tile, before, after }], ..Default::default() };
        edit.redo(content);
        edit
    }

    #[test]
    fn seek_goes_back_and_forth() {
        let mut data = content();
        let start = data.clone();
        let mut journal = Journal::default();
        let a = edit(&mut data, UVec2::ZERO, 1);
        assert_eq!(journal.push(a), 1);
        let one = data.clone();
        // The last tile is just one sample wide.
        let b = edit(&mut data, UVec2::new(2, 1), 2);
        journal.push(b);
        let two = data.clone();
        assert_ne!(one, two);
        let dirty = journal.seek(&mut data, 0);
        assert_eq!(data, start);
        assert_eq!(dirty.heights.unwrap(), Rect { min: UVec2::ZERO, max: UVec2::new(128, 127) });
        journal.seek(&mut data, 2);
        assert_eq!(data, two);
        journal.seek(&mut data, 1);
        assert_eq!(data, one);
        // A new edit throws away those to redo.
        let c = edit(&mut data, UVec2::ONE, 3);
        assert_eq!(journal.push(c), 2);
        journal.seek(&mut data, 99);
        assert_eq!(journal.position(), 2);
    }

    #[test]
    fn whole_changes_come_back() {
        let mut data = content();
        let start = data.clone();
        let def = TerrainDef { chunks: [1, 1], ..start.def.clone() };
        let edit = Edit {
            def: Some(Box::new((start.def.clone(), def.clone()))),
            replaced: Some((start.data.clone(), Arc::new(start.data.resized(&def)))),
            ..Default::default()
        };
        assert!(!edit.is_empty() && edit.redo(&mut data).def);
        assert_eq!(data.data.size, UVec2::splat(65));
        edit.undo(&mut data);
        assert_eq!(data, start);
    }

    #[test]
    fn plants_come_back() {
        let mut data = content();
        let p = |x: f32| PaintedPlant { position: Vec2::new(x, 0.0), scale: 1.0, yaw: 0.0 };
        Arc::make_mut(&mut data.data).plants.insert("Grass".into(), vec![p(1.0), p(2.0)]);
        let edit = Edit { plants: vec![PlantEdit { kind: "Grass".into(), added: vec![p(3.0)], removed: vec![p(1.0)] }], ..Default::default() };
        assert!(edit.redo(&mut data).plants);
        assert_eq!(data.data.plants["Grass"], [p(2.0), p(3.0)]);
        edit.undo(&mut data);
        assert_eq!(data.data.plants["Grass"], [p(2.0), p(1.0)]);
    }
}
