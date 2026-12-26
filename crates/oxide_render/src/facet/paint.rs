//! The painted vertex colours on the GPU ([`crate::vertex_paint`]): the hash table of
//! each painted object in one buffer, and for each instance of the frame where its table
//! is (`vertex_color` in `facet.wesl`).

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;
use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages};
use bevy::render::renderer::{RenderDevice, RenderQueue};

use crate::vertex_paint::PaintColors;

const LEAST_WORDS: usize = 1024;

/// Where the tables are in their buffer. A stroke makes a new table every frame: they go
/// one after the other, and when the buffer is full only those in use stay.
#[derive(Default)]
struct Places {
    /// The first word of each table, by [`PaintColors::id`].
    at: HashMap<u64, usize>,
    used: usize,
    capacity: usize,
}

impl Places {
    /// Finds a place for the tables that have none. True when all of them have moved and
    /// must be written again: into a larger buffer if `capacity` has grown.
    fn arrange(&mut self, tables: &[Arc<PaintColors>]) -> bool {
        let missing: usize = tables.iter().filter(|t| !self.at.contains_key(&t.id())).map(|t| t.table().len()).sum();
        let moved = self.used + missing > self.capacity;
        if moved {
            let all: usize = tables.iter().map(|t| t.table().len()).sum();
            *self = Self { capacity: self.capacity.max(all * 3).max(LEAST_WORDS), ..default() };
        }
        for table in tables {
            if !self.at.contains_key(&table.id()) {
                self.at.insert(table.id(), self.used);
                self.used += table.table().len();
            }
        }
        moved
    }
}

#[derive(Resource, Default)]
pub(crate) struct PaintBuffers {
    places: Places,
    /// `[first instance, count, first word of the table + 1 (0 = not painted)…]`.
    rows: Vec<u32>,
    rows_buffer: Option<Buffer>,
    tables_buffer: Option<Buffer>,
}

fn buffer(device: &RenderDevice, label: &'static str, words: usize) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: Some(label),
        size: words as u64 * 4,
        usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

impl PaintBuffers {
    /// Uploads the colours of the instances of this frame, which follow the instance `first`.
    pub(crate) fn update(&mut self, first: u32, painted: &[Option<Arc<PaintColors>>], device: &RenderDevice, queue: &RenderQueue) {
        let mut tables: Vec<Arc<PaintColors>> = Vec::new();
        for table in painted.iter().flatten() {
            if !tables.iter().any(|t| t.id() == table.id()) {
                tables.push(table.clone());
            }
        }
        let capacity = self.places.capacity;
        let known: Vec<u64> = self.places.at.keys().copied().collect();
        let moved = self.places.arrange(&tables) || self.tables_buffer.is_none();
        if self.tables_buffer.is_none() || self.places.capacity != capacity {
            self.tables_buffer = Some(buffer(device, "facet_paint_tables", self.places.capacity.max(LEAST_WORDS)));
        }
        if let Some(buffer) = &self.tables_buffer {
            for table in tables.iter().filter(|table| moved || !known.contains(&table.id())) {
                queue.write_buffer(buffer, self.places.at[&table.id()] as u64 * 4, bytemuck::cast_slice(table.table()));
            }
        }
        // Without paint the shader reads that no instance has any.
        let mut rows = vec![first, 0];
        if !tables.is_empty() {
            rows[1] = painted.len() as u32;
            rows.extend(painted.iter().map(|table| table.as_ref().map_or(0, |table| self.places.at[&table.id()] as u32 + 1)));
        }
        if self.rows_buffer.as_ref().is_none_or(|buffer| buffer.size() < rows.len() as u64 * 4) {
            self.rows_buffer = Some(buffer(device, "facet_paint_instances", (rows.len() * 2).max(LEAST_WORDS)));
            self.rows.clear();
        }
        if self.rows != rows {
            if let Some(buffer) = &self.rows_buffer {
                queue.write_buffer(buffer, 0, bytemuck::cast_slice(&rows));
            }
            self.rows = rows;
        }
    }

    /// The rows of the instances and the tables.
    pub(crate) fn buffers(&self) -> Option<(&Buffer, &Buffer)> {
        self.rows_buffer.as_ref().zip(self.tables_buffer.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(count: i32) -> Arc<PaintColors> {
        let mut colors = PaintColors::new(10);
        (0..count).for_each(|i| colors.set([i, 0, 0], [1; 4]));
        Arc::new(colors)
    }

    #[test]
    fn tables_stay_where_they_are_until_the_buffer_is_full() {
        let mut places = Places::default();
        let wall = painted(100);
        assert!(places.arrange(&[wall.clone()]));
        let at = places.at[&wall.id()];
        assert!(!places.arrange(&[wall.clone()]));
        // A stroke on a rock: a new table every frame.
        let mut moves = 0;
        for _ in 0..100 {
            let rock = painted(100);
            let moved = places.arrange(&[wall.clone(), rock.clone()]);
            moves += usize::from(moved);
            let spans = [&wall, &rock].map(|t| (places.at[&t.id()], places.at[&t.id()] + t.table().len()));
            assert!(spans[0].1 <= spans[1].0 || spans[1].1 <= spans[0].0, "{spans:?}");
            assert!(spans.iter().all(|span| span.1 <= places.capacity));
            assert!(moved || places.at.contains_key(&wall.id()));
        }
        assert!(moves < 60, "{moves}");
        assert_eq!(places.at[&wall.id()], at);
        assert!(places.capacity < 100 * 4 * 8 * 4, "{}", places.capacity);
    }
}
