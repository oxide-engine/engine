//! Heights, layer weights and painted plants, with their binary format.

use bevy::math::{IVec2, UVec2, Vec2, Vec3};
use oxide_protocol::terrain::{CHUNK_QUADS, MAX_CHUNKS, MAX_LAYERS, TerrainDef};
use std::collections::BTreeMap;

const MAGIC: &[u8; 4] = b"OXTR";
const VERSION: u32 = 1;

/// The weights of the eight layers on a sample: the sum is 255.
pub type Weights = [u8; MAX_LAYERS];

/// All the weight on the first layer.
pub const BASE_WEIGHTS: Weights = [255, 0, 0, 0, 0, 0, 0, 0];

/// A plant placed with the brush. Height and slope come from the terrain,
/// so they follow its edits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaintedPlant {
    /// Position on the ground (X and Y of the terrain), in metres from its centre.
    pub position: Vec2,
    pub scale: f32,
    /// Turn around Z, in radians; positive is to the right.
    pub yaw: f32,
}

/// The painted plants, by name of the vegetation type.
pub type Plants = BTreeMap<String, Vec<PaintedPlant>>;

#[derive(Debug, Clone, PartialEq)]
pub struct TerrainData {
    /// Samples per side (`chunk * 64 + 1`).
    pub size: UVec2,
    pub heights: Vec<u16>,
    pub weights: Vec<Weights>,
    pub plants: Plants,
}

/// From the grid to metres and back, for a given definition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub spacing: f32,
    pub min_height: f32,
    /// Metres per height step.
    pub step: f32,
    /// Local position of sample (0, 0).
    pub origin: Vec2,
}

impl Scale {
    pub fn new(def: &TerrainDef) -> Self {
        Self {
            spacing: def.spacing,
            min_height: def.min_height,
            step: (def.max_height - def.min_height) / 65535.0,
            origin: Vec2::from(def.extent()) * -0.5,
        }
    }

    pub fn height(&self, value: u16) -> f32 {
        self.min_height + value as f32 * self.step
    }

    /// The grid value (with decimals) of a height in metres.
    pub fn value(&self, height: f32) -> f32 {
        ((height - self.min_height) / self.step).clamp(0.0, 65535.0)
    }

    /// From local metres to grid coordinates.
    pub fn to_grid(&self, local: Vec2) -> Vec2 {
        (local - self.origin) / self.spacing
    }

    pub fn to_local(&self, grid: Vec2) -> Vec2 {
        self.origin + grid * self.spacing
    }
}

impl TerrainData {
    /// A flat terrain, at height 0 (or the closest possible).
    pub fn flat(def: &TerrainDef) -> Self {
        let size = UVec2::from(def.size());
        let count = (size.x * size.y) as usize;
        let ground = Scale::new(def).value(0.0).round() as u16;
        Self { size, heights: vec![ground; count], weights: vec![BASE_WEIGHTS; count], plants: Plants::new() }
    }

    pub fn chunks(&self) -> UVec2 {
        (self.size - UVec2::ONE) / CHUNK_QUADS
    }

    pub fn index(&self, x: u32, y: u32) -> usize {
        (y * self.size.x + x) as usize
    }

    /// The height at a point of the grid, on the two triangles of the square.
    /// `None` outside the terrain.
    pub fn height_at(&self, scale: &Scale, grid: Vec2) -> Option<f32> {
        let (cell, f) = self.cell(grid)?;
        let i = self.index(cell.x, cell.y);
        let w = self.size.x as usize;
        let [h00, h10, h01, h11] = [i, i + 1, i + w, i + w + 1].map(|i| scale.height(self.heights[i]));
        Some(if f.x + f.y <= 1.0 {
            h00 + (h10 - h00) * f.x + (h01 - h00) * f.y
        } else {
            h11 + (h01 - h11) * (1.0 - f.x) + (h10 - h11) * (1.0 - f.y)
        })
    }

    /// The (smooth) normal at a point of the grid.
    pub fn normal_at(&self, scale: &Scale, grid: Vec2) -> Option<Vec3> {
        let (cell, f) = self.cell(grid)?;
        let s = |x: u32, y: u32| self.slope(scale, x, y);
        let top = s(cell.x, cell.y).lerp(s(cell.x + 1, cell.y), f.x);
        let bottom = s(cell.x, cell.y + 1).lerp(s(cell.x + 1, cell.y + 1), f.x);
        let slope = top.lerp(bottom, f.y);
        Some(normal_of(slope))
    }

    /// The weight (0–1) of a layer at a point of the grid.
    pub fn weight_at(&self, grid: Vec2, layer: usize) -> Option<f32> {
        let (cell, f) = self.cell(grid)?;
        let w = |x: u32, y: u32| self.weights[self.index(x, y)][layer] as f32 / 255.0;
        let top = w(cell.x, cell.y) * (1.0 - f.x) + w(cell.x + 1, cell.y) * f.x;
        let bottom = w(cell.x, cell.y + 1) * (1.0 - f.x) + w(cell.x + 1, cell.y + 1) * f.x;
        Some(top * (1.0 - f.y) + bottom * f.y)
    }

    /// Slope along X and Y (metres over metres) at a sample.
    pub fn slope(&self, scale: &Scale, x: u32, y: u32) -> Vec2 {
        let last = self.size - UVec2::ONE;
        let (x0, x1) = (x.saturating_sub(1), (x + 1).min(last.x));
        let (y0, y1) = (y.saturating_sub(1), (y + 1).min(last.y));
        let h = |x: u32, y: u32| self.heights[self.index(x, y)] as f32;
        let delta = Vec2::new((h(x1, y) - h(x0, y)) / (x1 - x0) as f32, (h(x, y1) - h(x, y0)) / (y1 - y0) as f32);
        delta * (scale.step / scale.spacing)
    }

    fn cell(&self, grid: Vec2) -> Option<(UVec2, Vec2)> {
        let last = (self.size - UVec2::ONE).as_vec2();
        if !(grid.x >= 0.0 && grid.y >= 0.0 && grid.x <= last.x && grid.y <= last.y) {
            return None;
        }
        let cell = grid.as_uvec2().min(self.size - UVec2::splat(2));
        Some((cell, grid - cell.as_vec2()))
    }

    /// Brings the data to another number of chunks: the shared part stays where
    /// it is relative to the centre, the rest extends the edge.
    pub fn resized(&self, def: &TerrainDef) -> Self {
        let size = UVec2::from(def.size());
        if size == self.size {
            return self.clone();
        }
        let shift = (self.size.as_ivec2() - size.as_ivec2()) / 2;
        let last = self.size.as_ivec2() - IVec2::ONE;
        let count = (size.x * size.y) as usize;
        let mut out = Self { size, heights: Vec::with_capacity(count), weights: Vec::with_capacity(count), plants: self.plants.clone() };
        for y in 0..size.y as i32 {
            for x in 0..size.x as i32 {
                let from = (IVec2::new(x, y) + shift).clamp(IVec2::ZERO, last).as_uvec2();
                let i = self.index(from.x, from.y);
                out.heights.push(self.heights[i]);
                out.weights.push(self.weights[i]);
            }
        }
        let half = Vec2::from(def.extent()) * 0.5;
        for plants in out.plants.values_mut() {
            plants.retain(|p| p.position.abs().cmple(half).all());
        }
        out
    }

    /// Deletes a layer (its weight goes to the first one left) and shifts the others.
    pub fn remove_layer(&mut self, layer: usize) {
        for w in &mut self.weights {
            let gone = w[layer];
            w.copy_within(layer + 1.., layer);
            w[MAX_LAYERS - 1] = 0;
            w[0] = w[0].saturating_add(gone);
        }
    }

    /// The `.oxterraindata` file: header plus a zstd block. Heights
    /// are differences between neighbours, in byte planes: they compress much better.
    pub fn encode(&self) -> Vec<u8> {
        let count = self.heights.len();
        let mut raw = Vec::with_capacity(count * 10 + 1024);
        let mut high = Vec::with_capacity(count);
        for row in self.heights.chunks_exact(self.size.x as usize) {
            let mut previous = 0u16;
            for &h in row {
                let delta = h.wrapping_sub(previous);
                previous = h;
                // Zig-zag: small negative numbers stay small.
                let zigzag = (delta << 1) ^ (((delta as i16) >> 15) as u16);
                raw.push(zigzag as u8);
                high.push((zigzag >> 8) as u8);
            }
        }
        raw.append(&mut high);
        for layer in 0..MAX_LAYERS {
            raw.extend(self.weights.iter().map(|w| w[layer]));
        }
        raw.extend((self.plants.len() as u32).to_le_bytes());
        for (name, plants) in &self.plants {
            raw.extend((name.len() as u32).to_le_bytes());
            raw.extend(name.as_bytes());
            raw.extend((plants.len() as u32).to_le_bytes());
            for p in plants {
                for v in [p.position.x, p.position.y, p.scale, p.yaw] {
                    raw.extend(v.to_le_bytes());
                }
            }
        }
        let mut out = Vec::new();
        out.extend(MAGIC);
        out.extend(VERSION.to_le_bytes());
        out.extend(self.size.x.to_le_bytes());
        out.extend(self.size.y.to_le_bytes());
        out.extend((raw.len() as u64).to_le_bytes());
        out.extend(zstd::bulk::compress(&raw, 3).expect("in-memory compression"));
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut head = Reader(bytes);
        if head.take(4)? != MAGIC {
            return Err("not a terrain data file".into());
        }
        let version = head.u32()?;
        if version != VERSION {
            return Err(format!("unsupported terrain data version {version}"));
        }
        let size = UVec2::new(head.u32()?, head.u32()?);
        let max = MAX_CHUNKS * CHUNK_QUADS + 1;
        if size.min_element() < CHUNK_QUADS + 1 || size.max_element() > max || (size - UVec2::ONE) % CHUNK_QUADS != UVec2::ZERO {
            return Err(format!("invalid terrain size: {}×{}", size.x, size.y));
        }
        let length = u64::from_le_bytes(head.take(8)?.try_into().unwrap()) as usize;
        // Plants have no natural ceiling: a wide limit only prevents
        // a damaged file from asking for all the memory.
        if length > 4 << 30 {
            return Err("terrain data too large".into());
        }
        let raw = zstd::bulk::decompress(head.0, length).map_err(|e| e.to_string())?;
        let mut r = Reader(&raw);
        let count = (size.x * size.y) as usize;
        let (low, high) = (r.take(count)?, r.take(count)?);
        let mut heights = Vec::with_capacity(count);
        for (low, high) in low.chunks_exact(size.x as usize).zip(high.chunks_exact(size.x as usize)) {
            let mut previous = 0u16;
            for (&l, &h) in low.iter().zip(high) {
                let zigzag = u16::from_le_bytes([l, h]);
                previous = previous.wrapping_add((zigzag >> 1) ^ (zigzag & 1).wrapping_neg());
                heights.push(previous);
            }
        }
        let mut weights = vec![[0u8; MAX_LAYERS]; count];
        for layer in 0..MAX_LAYERS {
            for (w, &v) in weights.iter_mut().zip(r.take(count)?) {
                w[layer] = v;
            }
        }
        let mut plants = Plants::new();
        for _ in 0..r.u32()? {
            let length = r.u32()? as usize;
            let name = String::from_utf8_lossy(r.take(length)?).into_owned();
            let count = r.u32()? as usize;
            let bytes = r.take(count.checked_mul(16).ok_or("truncated terrain data")?)?;
            let list = bytes
                .chunks_exact(16)
                .map(|b| {
                    let f = |i: usize| f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
                    PaintedPlant { position: Vec2::new(f(0), f(1)), scale: f(2), yaw: f(3) }
                })
                .filter(|p| p.position.is_finite() && p.scale.is_finite() && p.yaw.is_finite())
                .collect();
            plants.insert(name, list);
        }
        Ok(Self { size, heights, weights, plants })
    }
}

/// The normal of a surface that rises by `slope` along X and Y.
pub fn normal_of(slope: Vec2) -> Vec3 {
    Vec3::new(-slope.x, -slope.y, 1.0).normalize()
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let (out, rest) = self.0.split_at_checked(count).ok_or("truncated terrain data")?;
        self.0 = rest;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn hills(chunks: [u32; 2]) -> (TerrainDef, TerrainData) {
        let def = TerrainDef { chunks, ..Default::default() };
        let mut data = TerrainData::flat(&def);
        for y in 0..data.size.y {
            for x in 0..data.size.x {
                let h = (x as f32 * 0.11).sin() * 12.0 + (y as f32 * 0.07).cos() * 20.0;
                let i = data.index(x, y);
                data.heights[i] = Scale::new(&def).value(h).round() as u16;
            }
        }
        (def, data)
    }

    #[test]
    fn file_round_trip() {
        let (_, mut data) = hills([2, 1]);
        data.weights[77] = [0, 100, 155, 0, 0, 0, 0, 0];
        data.heights[3] = 0;
        data.heights[4] = 65535;
        data.plants.insert("Grass".into(), vec![PaintedPlant { position: Vec2::new(1.5, -3.0), scale: 0.7, yaw: 2.0 }]);
        let bytes = data.encode();
        assert_eq!(TerrainData::decode(&bytes).unwrap(), data);
        assert!(bytes.len() < data.heights.len() * 4, "{}", bytes.len());
    }

    #[test]
    fn broken_files_are_errors() {
        let bytes = hills([1, 1]).1.encode();
        assert!(TerrainData::decode(b"oops").is_err());
        for cut in [5, 12, 23, 40, bytes.len() - 1] {
            assert!(TerrainData::decode(&bytes[..cut]).is_err(), "{cut}");
        }
    }

    #[test]
    fn flat_terrain_sits_at_zero() {
        let def = TerrainDef::default();
        let data = TerrainData::flat(&def);
        let scale = Scale::new(&def);
        let h = data.height_at(&scale, scale.to_grid(Vec2::new(3.3, -7.1))).unwrap();
        assert!(h.abs() < 0.01, "{h}");
        assert!(data.height_at(&scale, Vec2::new(-0.1, 0.0)).is_none());
        assert!(data.height_at(&scale, (data.size - UVec2::ONE).as_vec2()).is_some());
    }

    /// A slope that rises towards +X (forward) leans back, one that rises
    /// towards +Y (right) leans left; columns go along X, rows along Y.
    #[test]
    fn normals_point_up_and_away_from_the_rise() {
        let def = TerrainDef { chunks: [1, 1], ..Default::default() };
        let scale = Scale::new(&def);
        for axis in [0, 1] {
            let mut data = TerrainData::flat(&def);
            for y in 0..data.size.y {
                for x in 0..data.size.x {
                    let i = data.index(x, y);
                    let along = scale.to_local(Vec2::new(x as f32, y as f32))[axis];
                    data.heights[i] = scale.value(along * 0.5).round() as u16;
                }
            }
            let mut at = Vec2::new(3.0, 5.0);
            at[axis] = 10.0;
            let grid = scale.to_grid(at);
            assert!((data.height_at(&scale, grid).unwrap() - 5.0).abs() < 0.05);
            let normal = data.normal_at(&scale, grid).unwrap();
            let mut expected = Vec3::Z;
            expected[axis] = -0.5;
            assert!(normal.abs_diff_eq(expected.normalize(), 0.01), "{axis}: {normal}");
        }
    }

    /// The valley of the demo and of the Landscape template: the same heights (the
    /// template paints its woods on a layer the demo does not have), with the
    /// bottom along X (forward) and the mountains on both sides.
    #[test]
    fn the_valley_of_the_demo_runs_forward() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let read = |folder: &str| std::fs::read(format!("{root}/{folder}/Content/terrains/valley.oxterraindata")).unwrap();
        let data = TerrainData::decode(&read("games/terrain_demo")).unwrap();
        let template = TerrainData::decode(&read("templates/landscape")).unwrap();
        assert_eq!((data.size, &data.heights), (template.size, &template.heights));
        let row = |y: u32| (0..data.size.x).map(|x| data.heights[data.index(x, y)] as f32).sum::<f32>() / data.size.x as f32;
        let column = |x: u32| (0..data.size.y).map(|y| data.heights[data.index(x, y)] as f32).sum::<f32>() / data.size.y as f32;
        let last = data.size - UVec2::ONE;
        assert!(row(last.y / 2) + 2000.0 < row(0).min(row(last.y)), "{} {} {}", row(0), row(last.y / 2), row(last.y));
        assert!((column(0) - column(last.x / 2)).abs() < 2000.0, "{} {}", column(0), column(last.x / 2));
    }

    #[test]
    fn resize_keeps_the_center() {
        let (_, data) = hills([2, 2]);
        let out = data.resized(&TerrainDef { chunks: [4, 4], ..Default::default() });
        assert_eq!(out.heights[out.index(128, 128)], data.heights[data.index(64, 64)]);
        assert_eq!(out.heights[0], data.heights[0]);
        let back = out.resized(&TerrainDef { chunks: [2, 2], ..Default::default() });
        assert_eq!(back.heights, data.heights);
    }

    #[test]
    fn removing_a_layer_keeps_the_sum() {
        let (_, mut data) = hills([1, 1]);
        data.weights[5] = [10, 45, 200, 0, 0, 0, 0, 0];
        data.remove_layer(1);
        assert_eq!(data.weights[5], [55, 200, 0, 0, 0, 0, 0, 0]);
    }
}
