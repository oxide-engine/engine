//! A value per cell of a regular grid on the ground plane: the bed under the
//! water, the depth or the velocity of a flow state.

use glam::Vec2;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Grid {
    /// World position of the centre of cell (0, 0).
    pub origin: Vec2,
    /// Side of a cell, metres.
    pub cell: f32,
    pub width: usize,
    pub height: usize,
    /// Row by row, `x` fastest.
    pub values: Vec<f32>,
}

impl Grid {
    pub fn new(origin: Vec2, cell: f32, width: usize, height: usize, value: f32) -> Self {
        Self { origin, cell, width, height, values: vec![value; width * height] }
    }

    pub fn index(&self, x: usize, y: usize) -> usize {
        y * self.width + x
    }

    pub fn get(&self, x: usize, y: usize) -> f32 {
        self.values[self.index(x, y)]
    }

    pub fn set(&mut self, x: usize, y: usize, value: f32) {
        let i = self.index(x, y);
        self.values[i] = value;
    }

    /// World position of the centre of a cell.
    pub fn position(&self, x: usize, y: usize) -> Vec2 {
        self.origin + Vec2::new(x as f32, y as f32) * self.cell
    }

    /// The area the cells cover: min and max corners.
    pub fn bounds(&self) -> (Vec2, Vec2) {
        let half = Vec2::splat(self.cell * 0.5);
        (self.origin - half, self.position(self.width.saturating_sub(1), self.height.saturating_sub(1)) + half)
    }

    pub fn contains(&self, at: Vec2) -> bool {
        let (min, max) = self.bounds();
        at.cmpge(min).all() && at.cmple(max).all()
    }

    /// The value at a world point, bilinear between cell centres, clamped at
    /// the edges. `None` outside the grid.
    pub fn sample(&self, at: Vec2) -> Option<f32> {
        if self.width == 0 || self.height == 0 || !self.contains(at) {
            return None;
        }
        let local = (at - self.origin) / self.cell;
        let max = Vec2::new((self.width - 1) as f32, (self.height - 1) as f32);
        let local = local.clamp(Vec2::ZERO, max);
        let (x0, y0) = (local.x.floor() as usize, local.y.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(self.width - 1), (y0 + 1).min(self.height - 1));
        let (fx, fy) = (local.x - x0 as f32, local.y - y0 as f32);
        let top = self.get(x0, y0) + (self.get(x1, y0) - self.get(x0, y0)) * fx;
        let bottom = self.get(x0, y1) + (self.get(x1, y1) - self.get(x0, y1)) * fx;
        Some(top + (bottom - top) * fy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_bilinear_and_stay_inside() {
        let mut grid = Grid::new(Vec2::new(10.0, 20.0), 2.0, 3, 2, 0.0);
        grid.set(1, 0, 4.0);
        assert_eq!(grid.sample(Vec2::new(11.0, 20.0)), Some(2.0));
        assert_eq!(grid.sample(Vec2::new(12.0, 20.0)), Some(4.0));
        assert_eq!(grid.sample(Vec2::new(12.0, 21.0)), Some(2.0));
        assert_eq!(grid.sample(Vec2::new(0.0, 0.0)), None);
        // The half cell around the edge cells counts, clamped.
        assert_eq!(grid.sample(Vec2::new(9.0, 19.0)), Some(0.0));
    }
}
