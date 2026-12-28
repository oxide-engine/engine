//! The tiles of a virtual texture: its large levels cut into squares that are read, unpacked
//! and copied to the GPU one by one.
//!
//! A tile is a page of [`PAGE`] texels per side with a border of [`BORDER`] on every side,
//! which belongs to the tiles nearby: the filters of the GPU read it, so no seam is seen. The
//! border is a block wide, therefore a tile is cut out of the blocks the importer already
//! compressed: a virtual texture has the same texels as an ordinary one, bit by bit. Past the
//! edge of the texture comes the opposite edge, as it repeats.
//!
//! The file ([`TileFile`]):
//!
//! ```text
//! "OXVT", version                          8 bytes
//! format, width, height, levels            4 × u32
//! columns, rows, number of tiles, 0        4 × u32
//! where each tile is                       u64 each, level by level, row by row
//! the tiles, the coarsest levels first, each compressed on its own
//! ```
//!
//! The levels that are not here, from the first one that fits in [`COARSE_SIDE`] texels, are
//! in the KTX2 of the texture ([`Virtual::coarse`]): it is always whole in memory, it is what
//! is seen while a tile is on its way, and it is what whoever does not know about virtual
//! textures reads.
//!
//! **UDIM.** A set of pictures, one per square of UV space, is one texture with `columns` ×
//! `rows` of them ([`Set`]): the tiles do not care where a picture ends.

use std::collections::HashMap;
use std::io::{Error, ErrorKind, Result};

use oxide_platform::zstandard;

use super::ktx2::{KtxFile, level_size};

/// Texels of a page that are its own, per side.
pub const PAGE: u32 = 128;
/// Texels around them that belong to the pages nearby: filters read them.
pub const BORDER: u32 = 4;
/// Texels per side of a tile.
pub const SLOT: u32 = PAGE + 2 * BORDER;

/// Texels per side of the largest level that is not cut into tiles, and the same for each
/// picture of a UDIM set.
pub const COARSE_SIDE: u32 = 512;
pub const COARSE_SIDE_OF_SET: u32 = 256;

/// The bytes of a block of 4×4 texels, in all the formats of an import (BC7, BC5).
const BLOCK: usize = 16;
/// Blocks per side of a page, of its border and of a tile.
const PAGE_BLOCKS: u32 = PAGE / 4;
const BORDER_BLOCKS: u32 = BORDER / 4;
const SLOT_BLOCKS: u32 = SLOT / 4;
/// The bytes of a tile on the GPU.
pub const TILE_BYTES: usize = (SLOT_BLOCKS * SLOT_BLOCKS) as usize * BLOCK;
/// The bytes of a row of blocks of a tile.
pub const TILE_ROW_BYTES: u32 = SLOT_BLOCKS * BLOCK as u32;

const MAGIC: [u8; 4] = *b"OXVT";
const VERSION: u32 = 1;
const HEADER: usize = 40;
/// Bits of an entry: where the tile is, how long it is, whether it is compressed.
const OFFSET_BITS: u32 = 40;
const LENGTH_BITS: u32 = 23;
const PACKED: u64 = 1 << 63;
/// Levels a file may have: 512 texels · 2¹⁰ is more than any texture.
const MAX_LEVELS: u32 = 10;

fn invalid(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("virtual texture: {what}"))
}

/// The levels of a texture of this size that are cut into tiles: the others are in the KTX2.
pub fn tiled_levels(width: u32, height: u32, coarse: u32) -> u32 {
    (0..MAX_LEVELS).find(|&level| (width >> level).max(height >> level) <= coarse).unwrap_or(MAX_LEVELS)
}

/// The sides a texture must have to be cut into `levels` levels of tiles: every level has
/// whole blocks and is exactly half of the one before.
pub fn whole_size(width: u32, height: u32, levels: u32) -> (u32, u32) {
    let step = 4 << levels;
    (width.next_multiple_of(step), height.next_multiple_of(step))
}

/// Pages per side of a level.
pub fn level_pages(width: u32, height: u32, level: u32) -> [u32; 2] {
    let (width, height) = level_size(width, height, level);
    [width.div_ceil(PAGE), height.div_ceil(PAGE)]
}

/// Where a tile is in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub offset: u64,
    pub bytes: u64,
    packed: bool,
}

/// What the beginning of the file says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileFile {
    /// The `VkFormat` of the blocks, as in a KTX2.
    pub format: u32,
    /// Texels of level 0, of the whole set.
    pub width: u32,
    pub height: u32,
    /// How many levels are cut into tiles.
    pub levels: u32,
    /// The pictures of a UDIM set along U and V; one by one for an ordinary texture.
    pub columns: u32,
    pub rows: u32,
    places: Vec<u64>,
}

impl TileFile {
    /// Reads the header and the places of the tiles; `read` gives a range of the file.
    pub fn open(read: impl Fn(u64, u64) -> Result<Vec<u8>>) -> Result<Self> {
        let header = read(0, HEADER as u64)?;
        if header.len() < HEADER || header[..4] != MAGIC {
            return Err(invalid("not a file of tiles"));
        }
        let word = |k: usize| u32::from_le_bytes([header[k * 4], header[k * 4 + 1], header[k * 4 + 2], header[k * 4 + 3]]);
        if word(1) != VERSION {
            return Err(invalid("written by another version, import the texture again"));
        }
        let (format, width, height, levels, columns, rows, count) = (word(2), word(3), word(4), word(5), word(6), word(7), word(8));
        let mut file = Self { format, width, height, levels, columns, rows, places: Vec::new() };
        let sizes = [width, height, columns, rows].iter().all(|&v| v > 0) && (1..=MAX_LEVELS).contains(&levels);
        if !sizes || !matches!(format, 141 | 145 | 146) || whole_size(width, height, levels) != (width, height) || file.count() != count {
            return Err(invalid("the header makes no sense"));
        }
        let bytes = read(HEADER as u64, u64::from(count) * 8)?;
        if bytes.len() != count as usize * 8 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        file.places = bytes.chunks_exact(8).map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])).collect();
        Ok(file)
    }

    pub fn pages(&self, level: u32) -> [u32; 2] {
        level_pages(self.width, self.height, level)
    }

    /// Tiles of all the levels.
    pub fn count(&self) -> u32 {
        (0..self.levels).map(|level| self.pages(level).iter().product::<u32>()).sum()
    }

    /// Which tile a page of a level is; the pages of level 0 come first.
    pub fn index(&self, level: u32, x: u32, y: u32) -> Option<u32> {
        let [columns, rows] = (level < self.levels).then(|| self.pages(level))?;
        let before: u32 = (0..level).map(|level| self.pages(level).iter().product::<u32>()).sum();
        (x < columns && y < rows).then(|| before + y * columns + x)
    }

    pub fn place(&self, index: u32) -> Option<Place> {
        let entry = *self.places.get(index as usize)?;
        Some(Place { offset: entry & ((1 << OFFSET_BITS) - 1), bytes: entry >> OFFSET_BITS & ((1 << LENGTH_BITS) - 1), packed: entry & PACKED != 0 })
    }

    /// The bytes of all the tiles on the GPU.
    pub fn memory(&self) -> u64 {
        u64::from(self.count()) * TILE_BYTES as u64
    }

    /// A level out of its tiles, in rows of blocks: for who wants the texture whole.
    pub fn level(&self, level: u32, read: impl Fn(u64, u64) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
        let (width, height) = level_size(self.width, self.height, level);
        let (across, down) = ((width / 4) as usize, (height / 4) as usize);
        let mut out = vec![0; across * down * BLOCK];
        let [columns, rows] = self.pages(level);
        for (y, x) in (0..rows).flat_map(|y| (0..columns).map(move |x| (y, x))) {
            let place = self.index(level, x, y).and_then(|index| self.place(index)).ok_or_else(|| invalid("a tile is missing"))?;
            let tile = place.unpack(&read(place.offset, place.bytes)?)?;
            let (left, top) = ((x * PAGE_BLOCKS) as usize, (y * PAGE_BLOCKS) as usize);
            let bytes = (across - left).min(PAGE_BLOCKS as usize) * BLOCK;
            for row in 0..(down - top).min(PAGE_BLOCKS as usize) {
                let from = ((row as u32 + BORDER_BLOCKS) * SLOT_BLOCKS + BORDER_BLOCKS) as usize * BLOCK;
                let to = ((top + row) * across + left) * BLOCK;
                out[to..to + bytes].copy_from_slice(&tile[from..from + bytes]);
            }
        }
        Ok(out)
    }

    /// The whole texture as a KTX2, for who does not know about tiles: the levels from the
    /// first one whose sides are at most `side`. `coarse`: the KTX2 of the small levels.
    pub fn whole(&self, coarse: &[u8], side: u32, read: impl Fn(u64, u64) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
        let first = (0..self.levels).find(|&level| (self.width >> level).max(self.height >> level) <= side).unwrap_or(self.levels);
        let small = KtxFile::read_head(coarse)?.ok_or_else(|| invalid("the small levels are of another kind"))?;
        let mut levels = (first..self.levels).map(|level| self.level(level, &read)).collect::<Result<Vec<_>>>()?;
        for level in 0..small.levels.len() as u32 {
            levels.push(small.level(level, coarse)?);
        }
        let (width, height) = level_size(self.width, self.height, first);
        small.with_levels(width, height, &levels, false)
    }
}

impl Place {
    /// The blocks of a tile, row by row, out of its bytes in the file.
    pub fn unpack(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let tile = if self.packed { zstandard::decompress(bytes, TILE_BYTES)? } else { bytes.to_vec() };
        if tile.len() != TILE_BYTES {
            return Err(invalid("a tile does not have the size it should"));
        }
        Ok(tile)
    }
}

/// Pictures of the same size side by side: one, or the ones of a UDIM set. Each is a KTX2 with
/// all its levels.
pub struct Set {
    pub columns: u32,
    pub rows: u32,
    /// Row by row; the squares without a picture are empty, and seen as the average of
    /// nothing: black, or a flat normal.
    pub pictures: Vec<Option<Vec<u8>>>,
}

/// The two files of a virtual texture.
pub struct Virtual {
    /// The KTX2 with the small levels.
    pub coarse: Vec<u8>,
    pub tiles: Vec<u8>,
}

/// A level of a set, in rows of blocks.
struct Blocks {
    across: u32,
    down: u32,
    data: Vec<u8>,
}

impl Blocks {
    /// The blocks of a tile. Past an edge comes the opposite one.
    fn tile(&self, x: u32, y: u32) -> Vec<u8> {
        let wrap = |page: u32, k: u32, side: u32| (page * PAGE_BLOCKS + k + side - BORDER_BLOCKS % side) % side;
        let mut out = Vec::with_capacity(TILE_BYTES);
        for row in 0..SLOT_BLOCKS {
            let row = wrap(y, row, self.down) as usize * self.across as usize;
            for column in 0..SLOT_BLOCKS {
                let at = (row + wrap(x, column, self.across) as usize) * BLOCK;
                out.extend_from_slice(&self.data[at..at + BLOCK]);
            }
        }
        out
    }
}

/// Interleaves the bits of two numbers: tiles that are close in the picture are close in the
/// file.
fn morton(x: u32, y: u32) -> u64 {
    (0..32).fold(0, |code, bit| code | u64::from(x >> bit & 1) << (2 * bit) | u64::from(y >> bit & 1) << (2 * bit + 1))
}

impl Set {
    pub fn one(picture: Vec<u8>) -> Self {
        Self { columns: 1, rows: 1, pictures: vec![Some(picture)] }
    }

    /// Cuts the large levels into tiles. `None` if the texture is too small to have any.
    /// The sides of the pictures must be the ones of [`whole_size`].
    pub fn cut(&self) -> Result<Option<Virtual>> {
        let heads = self.pictures.iter().map(|bytes| bytes.as_deref().map(KtxFile::read_head).transpose().map(Option::flatten)).collect::<Result<Vec<_>>>()?;
        let Some(first) = heads.iter().flatten().next() else { return Err(invalid("no picture that can be cut into tiles")) };
        let (side_x, side_y) = (first.width, first.height);
        if heads.iter().flatten().any(|head| (head.width, head.height, head.format()) != (side_x, side_y, first.format())) {
            return Err(invalid("the pictures of a set must have the same size"));
        }
        let single = self.columns * self.rows == 1;
        let levels = tiled_levels(side_x, side_y, if single { COARSE_SIDE } else { COARSE_SIDE_OF_SET });
        if levels == 0 {
            return Ok(None);
        }
        if whole_size(side_x, side_y, levels) != (side_x, side_y) {
            return Err(invalid("the sides of the texture cannot be halved enough times"));
        }
        let (width, height) = (side_x * self.columns, side_y * self.rows);
        let mut file = TileFile { format: first.format(), width, height, levels, columns: self.columns, rows: self.rows, places: Vec::new() };
        file.places = vec![0; file.count() as usize];
        let head = HEADER + file.places.len() * 8;
        let mut data: Vec<u8> = Vec::new();
        // What is the same twice (a flat area) is written once.
        let mut known: HashMap<Vec<u8>, u64> = HashMap::new();
        for level in (0..levels).rev() {
            let blocks = self.blocks(&heads, level)?;
            let [columns, rows] = file.pages(level);
            let mut pages: Vec<[u32; 2]> = (0..rows).flat_map(|y| (0..columns).map(move |x| [x, y])).collect();
            pages.sort_by_key(|&[x, y]| morton(x, y));
            for [x, y] in pages {
                let tile = blocks.tile(x, y);
                let small = zstandard::compress(&tile, 3)?;
                let (bytes, packed) = if small.len() < tile.len() { (small, PACKED) } else { (tile, 0) };
                let entry = match known.get(&bytes) {
                    Some(&entry) => entry,
                    None => {
                        let entry = (head + data.len()) as u64 | (bytes.len() as u64) << OFFSET_BITS | packed;
                        if (head + data.len()) as u64 >> OFFSET_BITS != 0 {
                            return Err(invalid("too large"));
                        }
                        data.extend_from_slice(&bytes);
                        // Only what compresses well can be the same twice.
                        if bytes.len() < 256 {
                            known.insert(bytes, entry);
                        }
                        entry
                    }
                };
                let index = file.index(level, x, y).ok_or_else(|| invalid("a page outside"))?;
                file.places[index as usize] = entry;
            }
        }
        let mut tiles = Vec::with_capacity(head + data.len());
        tiles.extend_from_slice(&MAGIC);
        for word in [VERSION, file.format, width, height, levels, self.columns, self.rows, file.places.len() as u32, 0] {
            tiles.extend_from_slice(&word.to_le_bytes());
        }
        debug_assert_eq!(tiles.len(), HEADER);
        file.places.iter().for_each(|place| tiles.extend_from_slice(&place.to_le_bytes()));
        tiles.extend_from_slice(&data);
        Ok(Some(Virtual { coarse: self.coarse(&heads, first, levels)?, tiles }))
    }

    /// A level of all the pictures, side by side.
    fn blocks(&self, heads: &[Option<KtxFile>], level: u32) -> Result<Blocks> {
        let (width, height) = heads.iter().flatten().next().map(|head| level_size(head.width, head.height, level)).unwrap_or_default();
        let (across, down) = (width.div_ceil(4), height.div_ceil(4));
        let row_bytes = across as usize * BLOCK;
        let mut out = Blocks { across: across * self.columns, down: down * self.rows, data: Vec::new() };
        out.data = vec![0; (out.across * out.down) as usize * BLOCK];
        for (k, (head, bytes)) in heads.iter().zip(&self.pictures).enumerate() {
            let (column, row) = (k as u32 % self.columns, k as u32 / self.columns);
            let picture = match (head, bytes) {
                (Some(head), Some(bytes)) => head.level(level, bytes)?,
                _ => empty(heads, (across * down) as usize),
            };
            for (line, source) in picture.chunks_exact(row_bytes).enumerate() {
                let at = ((row * down) as usize + line) * out.across as usize * BLOCK + column as usize * row_bytes;
                out.data[at..at + row_bytes].copy_from_slice(source);
            }
        }
        Ok(out)
    }

    /// The KTX2 with the levels from `from` on.
    fn coarse(&self, heads: &[Option<KtxFile>], first: &KtxFile, from: u32) -> Result<Vec<u8>> {
        if let [Some(bytes)] = &self.pictures[..] {
            return first.tail(bytes, from);
        }
        // A level where a picture is smaller than a block cannot be put together.
        let whole = |level: u32| {
            let (width, height) = level_size(first.width, first.height, level);
            width % 4 == 0 && height % 4 == 0
        };
        let levels = (from..first.levels.len() as u32)
            .take_while(|&level| whole(level))
            .map(|level| self.blocks(heads, level).map(|blocks| blocks.data))
            .collect::<Result<Vec<_>>>()?;
        let (width, height) = level_size(first.width * self.columns, first.height * self.rows, from);
        first.with_levels(width, height, &levels, true)
    }
}

/// `count` blocks of a picture that is not there: a flat normal in BC5, black in BC7.
fn empty(heads: &[Option<KtxFile>], count: usize) -> Vec<u8> {
    let normal = heads.iter().flatten().next().is_some_and(|head| head.format() == 141);
    let block: [u8; BLOCK] = if normal {
        // Two channels of eight bytes: both ends at one half, every texel on the first.
        [128, 128, 0, 0, 0, 0, 0, 0, 128, 128, 0, 0, 0, 0, 0, 0]
    } else {
        // Mode 6 (the seventh bit), both ends at 0 with an opaque alpha.
        let bits: u128 = 1 << 6 | 0x7F << (7 + 6 * 7) | 0x7F << (7 + 7 * 7) | 1 << (7 + 8 * 7) | 1 << (8 + 8 * 7);
        bits.to_le_bytes()
    };
    block.repeat(count)
}

/// The place of a picture in a UDIM set: 1001 is the first, ten per row.
pub fn udim_place(number: u32) -> Option<[u32; 2]> {
    let k = number.checked_sub(1001)?;
    (k < 1000).then_some([k % 10, k / 10])
}

/// The name of a file of a UDIM set as what is before its number and what is after:
/// `skin.1001.png` → (`skin.`, 1001, `.png`).
pub fn udim_name(path: &str) -> Option<(&str, u32, &str)> {
    let folder = path.rfind('/').map_or(0, |at| at + 1);
    let dot = folder + path[folder..].rfind('.')?;
    let stem = &path[..dot];
    let start = stem.len().checked_sub(4).filter(|&start| start > folder)?;
    let number = stem.get(start..)?;
    let separated = matches!(stem.as_bytes()[start - 1], b'.' | b'_');
    let digits = number.bytes().all(|b| b.is_ascii_digit());
    let number = (separated && digits).then(|| number.parse().ok())??;
    udim_place(number).map(|_| (&path[..start], number, &path[dot..]))
}

#[cfg(test)]
mod tests {
    use super::super::ktx2::tests::{sample, texels};
    use super::*;

    fn read(bytes: &[u8]) -> impl Fn(u64, u64) -> Result<Vec<u8>> + '_ {
        |offset, len| bytes.get(offset as usize..(offset + len) as usize).map(<[u8]>::to_vec).ok_or_else(|| ErrorKind::UnexpectedEof.into())
    }

    /// The block at `x`, `y` of a level of the test picture.
    fn block(level: u32, across: u32, down: u32, x: u32, y: u32) -> Vec<u8> {
        let at = (y * across + x) as usize * BLOCK;
        texels(level, across * down * 16)[at..at + BLOCK].to_vec()
    }

    #[test]
    fn a_tile_has_the_blocks_of_the_texture_and_of_the_ones_nearby() {
        let picture = sample(2048, 1024, 146);
        let cut = Set::one(picture).cut().unwrap().unwrap();
        let file = TileFile::open(read(&cut.tiles)).unwrap();
        assert_eq!((file.format, file.width, file.height, file.levels), (146, 2048, 1024, 2), "2048 and 1024, then 512 in the KTX2");
        assert_eq!((file.pages(0), file.pages(1), file.count()), ([16, 8], [8, 4], 160));
        for (level, x, y) in [(0, 0, 0), (0, 15, 7), (0, 5, 3), (1, 7, 0)] {
            let place = file.place(file.index(level, x, y).unwrap()).unwrap();
            let tile = place.unpack(&read(&cut.tiles)(place.offset, place.bytes).unwrap()).unwrap();
            let (across, down) = (512 >> level, 256 >> level);
            for (column, row) in [(0, 0), (1, 1), (33, 33), (0, 20), (17, 33)] {
                let at = (row * SLOT_BLOCKS + column) as usize * BLOCK;
                let wanted = |page: u32, k: u32, side: u32| (page * 32 + k + side - 1) % side;
                let block = block(level, across, down, wanted(x, column, across), wanted(y, row, down));
                assert_eq!(tile[at..at + BLOCK], block, "level {level}, page {x} {y}, block {column} {row}");
            }
        }
        assert_eq!(file.index(0, 16, 0), None);
        assert_eq!(file.index(2, 0, 0), None);
    }

    #[test]
    fn the_whole_texture_comes_back_out_of_its_tiles() {
        for (width, height) in [(2048, 1024), (1088, 576), (1024, 64)] {
            let picture = sample(width, height, 145);
            let head = KtxFile::read_head(&picture).unwrap().unwrap();
            let cut = Set::one(picture.clone()).cut().unwrap().unwrap();
            let file = TileFile::open(read(&cut.tiles)).unwrap();
            let whole = file.whole(&cut.coarse, 16384, read(&cut.tiles)).unwrap();
            let again = KtxFile::read_head(&whole).unwrap().unwrap();
            assert_eq!((again.width, again.height, again.levels.len()), (width, height, head.levels.len()));
            for level in 0..head.levels.len() as u32 {
                assert_eq!(again.level(level, &whole).unwrap(), head.level(level, &picture).unwrap(), "{width}×{height}, level {level}");
            }
            // Who has a limit gets a smaller one.
            let smaller = file.whole(&cut.coarse, 1024, read(&cut.tiles)).unwrap();
            assert!(KtxFile::read_head(&smaller).unwrap().unwrap().width <= 1024);
        }
    }

    #[test]
    fn a_small_texture_has_no_tiles_and_a_wrong_size_is_refused() {
        assert!(Set::one(sample(512, 512, 145)).cut().unwrap().is_none());
        assert!(Set::one(sample(1028, 1024, 145)).cut().is_err());
        assert_eq!(whole_size(5000, 3000, tiled_levels(5000, 3000, COARSE_SIDE)), (5056, 3008));
        assert_eq!(tiled_levels(8192, 8192, COARSE_SIDE), 4);
        assert_eq!(tiled_levels(512, 100, COARSE_SIDE), 0);
    }

    #[test]
    fn a_udim_set_is_one_texture() {
        let picture = || sample(1024, 1024, 146);
        let set = Set { columns: 3, rows: 2, pictures: vec![Some(picture()), None, Some(picture()), None, Some(picture()), None] };
        let cut = set.cut().unwrap().unwrap();
        let file = TileFile::open(read(&cut.tiles)).unwrap();
        assert_eq!((file.width, file.height, file.levels, file.columns, file.rows), (3072, 2048, 2, 3, 2), "each picture down to 256");
        let coarse = KtxFile::read_head(&cut.coarse).unwrap().unwrap();
        assert_eq!((coarse.width, coarse.height, coarse.levels.len()), (768, 512, 7), "down to pictures of 4 texels");
        let level = file.level(0, read(&cut.tiles)).unwrap();
        let at = |x: u32, y: u32| level[(y * 768 + x) as usize * BLOCK..][..BLOCK].to_vec();
        assert_eq!(at(3, 5), block(0, 256, 256, 3, 5));
        assert_eq!(at(512 + 3, 5), block(0, 256, 256, 3, 5), "the third picture");
        assert_eq!(at(256 + 3, 5), empty(&[None], 1), "no picture here");
        assert_eq!(at(256 + 7, 256 + 9), block(0, 256, 256, 7, 9), "the second row");
        // The empty squares are written once.
        let empty_at = |x, y| file.place(file.index(0, x, y).unwrap()).unwrap();
        assert_eq!(empty_at(10, 3), empty_at(12, 4));
    }

    #[test]
    fn the_names_of_a_udim_set() {
        assert_eq!(udim_name("props/skin.1001.png"), Some(("props/skin.", 1001, ".png")));
        assert_eq!(udim_name("skin_1012.tga"), Some(("skin_", 1012, ".tga")));
        for other in ["skin.png", "photo.0999.png", "1001.png", "x1001.png", "a.2001/skin.png", "scan.12345.png"] {
            assert_eq!(udim_name(other), None, "{other}");
        }
        assert_eq!(udim_place(1001), Some([0, 0]));
        assert_eq!(udim_place(1023), Some([2, 2]));
    }

    #[test]
    fn what_is_not_a_file_of_tiles_is_refused() {
        let cut = Set::one(sample(1024, 1024, 146)).cut().unwrap().unwrap();
        assert!(TileFile::open(read(&cut.tiles[..100])).is_err());
        let mut other = cut.tiles.clone();
        other[4] = 9;
        assert!(TileFile::open(read(&other)).is_err());
        let mut wrong = cut.tiles;
        wrong[12] = 7;
        assert!(TileFile::open(read(&wrong)).is_err());
        assert!(TileFile::open(read(&sample(64, 64, 146))).is_err());
    }
}
