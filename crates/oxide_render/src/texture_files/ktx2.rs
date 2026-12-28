//! The part of a KTX2 file that streaming needs: where each level is, and a smaller file
//! made of the last levels alone.
//!
//! A KTX2 keeps its levels one after the other, the smallest first, and Zstandard is
//! applied to each on its own: the small levels can be read without the large ones, with
//! one read from the beginning of the file. [`KtxFile::tail`] turns that beginning into a
//! whole KTX2 of a smaller picture, which any loader reads.

use std::io::{Error, ErrorKind, Result};

use oxide_platform::zstandard;

const IDENTIFIER: [u8; 12] = *b"\xABKTX 20\xBB\r\n\x1A\n";
const HEADER: usize = 80;
const LEVEL_ENTRY: usize = 24;
const ZSTANDARD: u32 = 2;

/// Enough for the header, the index and the descriptors of any texture of an import.
pub const HEAD_BYTES: u64 = 4096;

/// One level: where it is in the file and how long it is once decompressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub offset: u64,
    pub bytes: u64,
    pub decompressed: u64,
}

/// What the head of a KTX2 says. Only flat textures of blocks of sixteen bytes a 4×4
/// square (BC7, BC5), which is what an import writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KtxFile {
    pub width: u32,
    pub height: u32,
    pub levels: Vec<Level>,
    zstandard: bool,
    /// The header, the index of the levels and the descriptors, as they are in the file.
    head: Vec<u8>,
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from(u32_at(bytes, at)) | u64::from(u32_at(bytes, at + 4)) << 32
}

fn invalid(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("KTX2: {what}"))
}

impl KtxFile {
    /// From the first bytes of the file. `None` if it is not a texture that streams: a
    /// cubemap, an array, a format without blocks of sixteen bytes.
    pub fn read_head(bytes: &[u8]) -> Result<Option<Self>> {
        if bytes.len() < HEADER || bytes[..12] != IDENTIFIER {
            return Err(invalid("not a KTX2 file"));
        }
        let format = u32_at(bytes, 12);
        let (width, height, depth) = (u32_at(bytes, 20), u32_at(bytes, 24), u32_at(bytes, 28));
        let (layers, faces, count) = (u32_at(bytes, 32), u32_at(bytes, 36), u32_at(bytes, 40) as usize);
        let supercompression = u32_at(bytes, 44);
        // VK_FORMAT_BC5_UNORM_BLOCK, BC5_SNORM, BC7_UNORM, BC7_SRGB.
        let blocks = matches!(format, 141 | 142 | 145 | 146);
        if !blocks || depth > 1 || layers > 1 || faces != 1 || count < 2 || !matches!(supercompression, 0 | ZSTANDARD) {
            return Ok(None);
        }
        let index = HEADER + count * LEVEL_ENTRY;
        if count > 32 || bytes.len() < index {
            return Err(invalid("the index of the levels is cut"));
        }
        let levels: Vec<Level> = (0..count)
            .map(|level| {
                let at = HEADER + level * LEVEL_ENTRY;
                Level { offset: u64_at(bytes, at), bytes: u64_at(bytes, at + 8), decompressed: u64_at(bytes, at + 16) }
            })
            .collect();
        for (level, entry) in levels.iter().enumerate() {
            let (w, h) = level_size(width, height, level as u32);
            if entry.decompressed != u64::from(w.div_ceil(4)) * u64::from(h.div_ceil(4)) * 16 {
                return Err(invalid("a level does not have the size it should"));
            }
        }
        // The levels start after the descriptors, the smallest first.
        let start = levels[count - 1].offset;
        let ordered = levels.windows(2).all(|pair| pair[1].offset + pair[1].bytes <= pair[0].offset);
        if !ordered || (bytes.len() as u64) < start {
            return Ok(None);
        }
        Ok(Some(Self { width, height, levels, zstandard: supercompression == ZSTANDARD, head: bytes[..start as usize].to_vec() }))
    }

    /// The first level whose sides are at most `size`.
    pub fn level_for(&self, size: u32) -> u32 {
        let last = self.levels.len() as u32 - 1;
        (0..last).find(|&level| level_size(self.width, self.height, level).0.max(level_size(self.width, self.height, level).1) <= size).unwrap_or(last)
    }

    /// How much of the file holds the levels from `first` on.
    pub fn end_of(&self, first: u32) -> u64 {
        let level = self.levels[first as usize];
        level.offset + level.bytes
    }

    /// The bytes of the levels from `first` on, once they are on the GPU.
    pub fn memory(&self, first: u32) -> u64 {
        self.levels[first as usize..].iter().map(|level| level.decompressed).sum()
    }

    /// A KTX2 with the levels from `first` on, out of the beginning of this one
    /// (at least [`Self::end_of`] bytes).
    pub fn tail(&self, bytes: &[u8], first: u32) -> Result<Vec<u8>> {
        let count = self.levels.len() - first as usize;
        let start = self.levels[self.levels.len() - 1].offset as usize;
        let end = self.end_of(first) as usize;
        if bytes.len() < end {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        // The index loses the entries of the levels left out; what follows moves back by
        // a multiple of 24 bytes, and the levels must stay on multiples of sixteen.
        let descriptors = HEADER + self.levels.len() * LEVEL_ENTRY;
        let removed = first as usize * LEVEL_ENTRY;
        let new_start = (start - removed).next_multiple_of(16);
        let back = |offset: u64| if offset == 0 { 0 } else { offset - removed as u64 };
        let (width, height) = level_size(self.width, self.height, first);
        let mut out = Vec::with_capacity(new_start + end - start);
        out.extend_from_slice(&self.head[..HEADER]);
        out[20..24].copy_from_slice(&width.to_le_bytes());
        out[24..28].copy_from_slice(&height.to_le_bytes());
        out[40..44].copy_from_slice(&(count as u32).to_le_bytes());
        for at in [48, 56] {
            let moved = back(u64::from(u32_at(&self.head, at))) as u32;
            out[at..at + 4].copy_from_slice(&moved.to_le_bytes());
        }
        let moved = back(u64_at(&self.head, 64));
        out[64..72].copy_from_slice(&moved.to_le_bytes());
        for level in &self.levels[first as usize..] {
            out.extend_from_slice(&(level.offset - start as u64 + new_start as u64).to_le_bytes());
            out.extend_from_slice(&level.bytes.to_le_bytes());
            out.extend_from_slice(&level.decompressed.to_le_bytes());
        }
        out.extend_from_slice(&self.head[descriptors..]);
        out.resize(new_start, 0);
        out.extend_from_slice(&bytes[start..end]);
        Ok(out)
    }

    /// The `VkFormat` of the blocks.
    pub fn format(&self) -> u32 {
        u32_at(&self.head, 12)
    }

    /// The blocks of a level, row by row, out of the whole file.
    pub fn level(&self, level: u32, file: &[u8]) -> Result<Vec<u8>> {
        let entry = self.levels.get(level as usize).ok_or_else(|| invalid("there is no such level"))?;
        let bytes = file.get(entry.offset as usize..(entry.offset + entry.bytes) as usize).ok_or(ErrorKind::UnexpectedEof)?;
        let mut out = vec![0; entry.decompressed as usize];
        let (width, _) = level_size(self.width, self.height, level);
        self.unpack(level, bytes, &mut out, width.div_ceil(4) as usize * 16)?;
        Ok(out)
    }

    /// Another texture of the same kind with these levels, the largest first. `pack`:
    /// compressed, for a file; otherwise ready to be read at once.
    pub fn with_levels(&self, width: u32, height: u32, levels: &[Vec<u8>], pack: bool) -> Result<Vec<u8>> {
        let old_index = HEADER + self.levels.len() * LEVEL_ENTRY;
        let index = HEADER + levels.len() * LEVEL_ENTRY;
        let descriptors = &self.head[old_index..];
        let moved = |offset: u64| if offset == 0 { 0 } else { offset - old_index as u64 + index as u64 };
        let mut out = self.head[..HEADER].to_vec();
        for (at, value) in [(20, width), (24, height), (40, levels.len() as u32), (44, if pack { ZSTANDARD } else { 0 })] {
            out[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for at in [48, 56] {
            let offset = moved(u64::from(u32_at(&self.head, at))) as u32;
            out[at..at + 4].copy_from_slice(&offset.to_le_bytes());
        }
        let offset = moved(u64_at(&self.head, 64));
        out[64..72].copy_from_slice(&offset.to_le_bytes());
        out.resize(index, 0);
        out.extend_from_slice(descriptors);
        for (level, blocks) in levels.iter().enumerate().rev() {
            if !pack || level + 1 == levels.len() {
                out.resize(out.len().next_multiple_of(16), 0);
            }
            let entry = HEADER + level * LEVEL_ENTRY;
            let offset = out.len() as u64;
            if pack {
                out.extend_from_slice(&zstandard::compress(blocks, 0)?);
            } else {
                out.extend_from_slice(blocks);
            }
            let bytes = out.len() as u64 - offset;
            for (k, value) in [offset, bytes, blocks.len() as u64].into_iter().enumerate() {
                out[entry + k * 8..entry + k * 8 + 8].copy_from_slice(&value.to_le_bytes());
            }
        }
        Ok(out)
    }

    /// Decompresses a level into `out`, whose rows of blocks are `row_bytes` apart: the
    /// layout of a buffer that is copied to a texture. `bytes` are those of the level.
    pub fn unpack(&self, level: u32, bytes: &[u8], out: &mut [u8], row_bytes: usize) -> Result<()> {
        let (width, height) = level_size(self.width, self.height, level);
        let (row, rows) = (width.div_ceil(4) as usize * 16, height.div_ceil(4) as usize);
        let whole;
        let data = if self.zstandard {
            whole = zstandard::decompress(bytes, self.levels[level as usize].decompressed as usize)?;
            &whole[..]
        } else {
            bytes
        };
        if data.len() != row * rows || row_bytes < row || out.len() < row_bytes * (rows - 1) + row {
            return Err(invalid("a level does not have the size it should"));
        }
        for (k, source) in data.chunks_exact(row).enumerate() {
            out[k * row_bytes..k * row_bytes + row].copy_from_slice(source);
        }
        Ok(())
    }
}

/// The sides of a level, in texels.
pub fn level_size(width: u32, height: u32, level: u32) -> (u32, u32) {
    ((width >> level).max(1), (height >> level).max(1))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The length, then one basic block (version 2, 56 bytes) for BC7, of two samples.
    fn descriptors() -> Vec<u8> {
        let mut out = vec![0u8; 60];
        out[..4].copy_from_slice(&60u32.to_le_bytes());
        out[8..12].copy_from_slice(&[2, 0, 56, 0]);
        out[12..21].copy_from_slice(&[134, 1, 1, 0, 3, 3, 0, 0, 16]);
        out
    }

    /// The bytes of a level: noise, which does not compress.
    pub(crate) fn texels(level: u32, bytes: u32) -> Vec<u8> {
        (0..bytes).map(|k| ((k ^ (level << 24)).wrapping_mul(0x9E37_79B1) >> 21) as u8).collect()
    }

    /// A KTX2 like the ones of an import: BC7, all the levels, Zstandard on each.
    pub(crate) fn sample(width: u32, height: u32, format: u32) -> Vec<u8> {
        let count = 32 - width.max(height).leading_zeros();
        let descriptors = descriptors();
        let mut data = Vec::new();
        let mut entries = vec![[0u64; 3]; count as usize];
        let start = (HEADER + count as usize * LEVEL_ENTRY + descriptors.len()).next_multiple_of(16);
        for level in (0..count).rev() {
            let (w, h) = level_size(width, height, level);
            let plain = texels(level, w.div_ceil(4) * h.div_ceil(4) * 16);
            let packed = zstandard::compress(&plain, 0).unwrap();
            entries[level as usize] = [(start + data.len()) as u64, packed.len() as u64, plain.len() as u64];
            data.extend_from_slice(&packed);
        }
        let mut out = IDENTIFIER.to_vec();
        for value in [format, 1, width, height, 0, 0, 1, count, ZSTANDARD] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        let at = (HEADER + count as usize * LEVEL_ENTRY) as u32;
        for value in [at, descriptors.len() as u32, 0, 0, 0, 0, 0, 0] {
            out.extend_from_slice(&value.to_le_bytes());
        }
        assert_eq!(out.len(), HEADER);
        for entry in entries {
            entry.iter().for_each(|value| out.extend_from_slice(&value.to_le_bytes()));
        }
        out.extend_from_slice(&descriptors);
        out.resize(start, 0);
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn the_tail_is_a_smaller_texture_with_the_same_levels() {
        let file = sample(1024, 256, 146);
        let ktx = KtxFile::read_head(&file[..file.len().min(HEAD_BYTES as usize)]).unwrap().unwrap();
        assert_eq!((ktx.width, ktx.height, ktx.levels.len()), (1024, 256, 11));
        for first in [1, 2, 3, 9] {
            let end = ktx.end_of(first) as usize;
            assert!(end < file.len());
            let tail = ktx.tail(&file[..end], first).unwrap();
            let small = KtxFile::read_head(&tail).unwrap().expect("still a texture that streams");
            assert_eq!((small.width, small.height), level_size(1024, 256, first));
            assert_eq!(small.levels.len(), 11 - first as usize);
            for level in 0..small.levels.len() as u32 {
                let (a, b) = (small.levels[level as usize], ktx.levels[(level + first) as usize]);
                assert_eq!(a.offset % 16, b.offset % 16, "the same alignment");
                assert_eq!(tail[a.offset as usize..][..a.bytes as usize], file[b.offset as usize..][..b.bytes as usize]);
            }
            // The descriptors are where the header says.
            let at = u32_at(&tail, 48) as usize;
            assert_eq!(tail[at..at + 60], descriptors());
        }
        assert!(ktx.tail(&file[..ktx.end_of(2) as usize - 1], 2).is_err(), "a file that is cut");
    }

    /// The reader of Bevy's loader accepts the tail, with the right sizes.
    #[test]
    fn other_readers_accept_the_tail() {
        let file = sample(512, 512, 145);
        let ktx = KtxFile::read_head(&file).unwrap().unwrap();
        let tail = ktx.tail(&file, 2).unwrap();
        let reader = ::ktx2::Reader::new(&tail).expect("a valid KTX2");
        assert_eq!((reader.header().pixel_width, reader.header().level_count), (128, 8));
        let first = reader.levels().next().unwrap();
        assert_eq!(zstandard::decompress(first.data, 1 << 20).unwrap().len(), 128 * 128);
    }

    #[test]
    fn levels_are_unpacked_with_the_rows_apart() {
        let file = sample(64, 64, 141);
        let ktx = KtxFile::read_head(&file).unwrap().unwrap();
        let level = ktx.levels[1];
        let mut out = vec![0u8; 256 * 8];
        ktx.unpack(1, &file[level.offset as usize..][..level.bytes as usize], &mut out, 256).unwrap();
        let plain = texels(1, 32 * 32);
        assert_eq!((&out[..128], &out[256..384]), (&plain[..128], &plain[128..256]));
        assert_eq!(out[128..256], [0u8; 128]);
        assert_eq!(ktx.level_for(64), 0);
        assert_eq!(ktx.level_for(63), 1);
        assert_eq!(ktx.level_for(1), 6);
        assert_eq!(ktx.memory(5), 32, "two levels of one block");
    }

    /// Cubemaps, arrays and other formats are loaded whole, as before.
    #[test]
    fn what_does_not_stream_is_left_alone() {
        let file = sample(64, 64, 97);
        assert_eq!(KtxFile::read_head(&file).unwrap(), None);
        let mut cube = sample(64, 64, 145);
        cube[36] = 6;
        assert_eq!(KtxFile::read_head(&cube).unwrap(), None);
        assert!(KtxFile::read_head(b"glTF").is_err());
    }
}
