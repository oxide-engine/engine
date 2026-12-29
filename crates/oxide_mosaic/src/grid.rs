//! The two grids of a large world. Tiles are how a level is written; cells are what is loaded.
//! Both start from the origin of the world and have sides of 32 m times a power of two, so the
//! side of one always fits a whole number of times in the other.
//!
//! X goes forward and Y to the right (`docs/axes.md`): the height does not matter here.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The smallest side of a tile or of a cell, in metres.
pub const SMALLEST: f32 = 32.0;
/// The largest side.
pub const LARGEST: f32 = 4096.0;

/// The side a grid can have that is nearest to `side`.
pub fn fit(side: f32) -> f32 {
    if !side.is_finite() || side <= SMALLEST {
        return SMALLEST;
    }
    (SMALLEST * (side / SMALLEST).log2().round().exp2()).clamp(SMALLEST, LARGEST)
}

fn square(at: [f32; 2], side: f32) -> (i32, i32) {
    let index = |v: f32| if v.is_finite() { (v / side).floor() as i32 } else { 0 };
    (index(at[0]), index(at[1]))
}

/// A file of a level in tiles: the objects that stand in a square of the world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Tile {
    pub x: i32,
    pub y: i32,
}

impl Tile {
    pub const EXTENSION: &'static str = "oxtile";

    pub fn at(point: [f32; 2], side: f32) -> Self {
        let (x, y) = square(point, side);
        Self { x, y }
    }

    /// The name of its file: the corner with the smallest X and Y, in metres.
    pub fn file(self, side: f32) -> String {
        format!("x{}_y{}.{}", self.x * side as i32, self.y * side as i32, Self::EXTENSION)
    }

    /// The tile a file is, if its name is one of this grid.
    pub fn from_file(name: &str, side: f32) -> Option<Self> {
        let (x, y) = name.strip_suffix(Self::EXTENSION)?.strip_suffix('.')?.strip_prefix('x')?.split_once("_y")?;
        let index = |text: &str| {
            let metres: i32 = text.parse().ok()?;
            (metres % side as i32 == 0).then_some(metres / side as i32)
        };
        Some(Self { x: index(x)?, y: index(y)? })
    }
}

/// The folder of the tiles of a level: `levels/city.scn.ron` has them in `levels/city.tiles`.
pub fn tiles_folder(level: &str) -> String {
    format!("{}.tiles", level.strip_suffix(".scn.ron").unwrap_or(level))
}

/// What is loaded at once: the objects that stand in a square of the world and are of a size
/// that suits it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cell {
    /// 0 for the smallest cells; each step is twice as wide.
    pub step: u8,
    pub x: i32,
    pub y: i32,
}

impl fmt::Display for Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{},{}", self.step, self.x, self.y)
    }
}

impl Cell {
    /// The widest cells, for what is as large as a mountain.
    pub const LAST_STEP: u8 = 6;

    /// The cell of an object. Its size alone says how wide the cell is, never whether it
    /// crosses a line of the grid: an object that is moved a little does not end up in a cell
    /// sixteen times larger.
    pub fn of(point: [f32; 2], radius: f32, side: f32) -> Self {
        // At most a quarter of the side can stick out.
        let wanted = 4.0 * radius.max(0.0) / side;
        let step = if wanted <= 1.0 { 0.0 } else { wanted.log2().ceil() };
        let step = if step.is_finite() { step as u8 } else { 0 }.min(Self::LAST_STEP);
        let (x, y) = square(point, side * f32::from(1u16 << step));
        Self { step, x, y }
    }

    pub fn side(self, smallest: f32) -> f32 {
        smallest * f32::from(1u16 << self.step)
    }

    /// The corner with the smallest X and Y, and the opposite one.
    pub fn bounds(self, smallest: f32) -> ([f32; 2], [f32; 2]) {
        let side = self.side(smallest);
        let low = [self.x as f32 * side, self.y as f32 * side];
        (low, [low[0] + side, low[1] + side])
    }

    /// How far a point is from what stands in the cell, on the ground; 0 inside. It counts
    /// what sticks out.
    pub fn distance(self, point: [f32; 2], smallest: f32) -> f32 {
        let (low, high) = self.bounds(smallest);
        let out = self.side(smallest) / 4.0;
        let away = |axis: usize| (low[axis] - out - point[axis]).max(point[axis] - high[axis] - out).max(0.0);
        away(0).hypot(away(1))
    }

    /// The cells of a step that are nearer than `range` to a point.
    pub fn around(point: [f32; 2], range: f32, step: u8, smallest: f32) -> impl Iterator<Item = Self> {
        let side = smallest * f32::from(1u16 << step);
        let reach = range + side / 4.0;
        let (low_x, low_y) = square([point[0] - reach, point[1] - reach], side);
        let (high_x, high_y) = square([point[0] + reach, point[1] + reach], side);
        (low_y..=high_y)
            .flat_map(move |y| (low_x..=high_x).map(move |x| Self { step, x, y }))
            .filter(move |cell| cell.distance(point, smallest) <= range)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sides_of_a_grid_are_powers_of_two() {
        assert_eq!([0.0, 33.0, 100.0, 256.0, 300.0, 1e9, f32::NAN].map(fit), [32.0, 32.0, 128.0, 256.0, 256.0, 4096.0, 32.0]);
    }

    #[test]
    fn a_tile_and_its_file_name_the_same_square() {
        for point in [[0.0, 0.0], [-0.1, 300.0], [511.9, -4000.0]] {
            let tile = Tile::at(point, 256.0);
            assert_eq!(Tile::from_file(&tile.file(256.0), 256.0), Some(tile));
        }
        assert_eq!(Tile::at([-0.1, 300.0], 256.0).file(256.0), "x-256_y256.oxtile");
        assert_eq!(Tile::from_file("x-256_y128.oxtile", 256.0), None, "of a finer grid");
        assert_eq!(Tile::from_file("main.scn.ron", 256.0), None);
        assert_eq!(tiles_folder("levels/city.scn.ron"), "levels/city.tiles");
    }

    #[test]
    fn the_size_of_an_object_chooses_its_cell_and_not_the_lines_it_crosses() {
        // A house on the crossing of four cells.
        assert_eq!(Cell::of([0.0, 0.0], 8.0, 64.0).step, 0);
        assert_eq!(Cell::of([1.0, -1.0], 8.0, 64.0), Cell { step: 0, x: 0, y: -1 });
        assert_eq!(Cell::of([10.0, 10.0], 16.0, 64.0).step, 0);
        assert_eq!(Cell::of([10.0, 10.0], 17.0, 64.0).step, 1);
        assert_eq!(Cell::of([10.0, 10.0], 1e9, 64.0).step, Cell::LAST_STEP);
        assert_eq!(Cell::of([10.0, 10.0], f32::NAN, 64.0).step, 0);
        for radius in [1.0, 16.0, 20.0, 60.0, 200.0] {
            let cell = Cell::of([500.0, 500.0], radius, 64.0);
            assert!(radius <= cell.side(64.0) / 4.0, "{radius} m sticks out too much of {cell}");
        }
    }

    #[test]
    fn the_cells_around_a_point_are_all_those_in_range() {
        let point = [100.0, -30.0];
        for step in 0..3 {
            let found: Vec<Cell> = Cell::around(point, 200.0, step, 64.0).collect();
            let all = (-20..20).flat_map(|y| (-20..20).map(move |x| Cell { step, x, y })).filter(|cell| cell.distance(point, 64.0) <= 200.0).count();
            assert_eq!(found.len(), all);
            assert!(found.contains(&Cell { step, ..Cell::of(point, 0.0, 64.0 * f32::from(1u16 << step)) }));
        }
        let cell = Cell { step: 0, x: 0, y: 0 };
        assert_eq!(cell.distance([32.0, 32.0], 64.0), 0.0);
        assert_eq!(cell.distance([64.0 + 16.0 + 30.0, 64.0 + 16.0 + 40.0], 64.0), 50.0);
    }
}
